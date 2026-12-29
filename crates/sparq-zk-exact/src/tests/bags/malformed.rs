//! Issuers sign arbitrary tables. Such rows may be odd terms, but they never
//! pass for unused rows, unbound cells or terms of another credential.
use super::*;
use ark_ff::{BigInteger, Field, PrimeField};
use oxrdf::{Literal, NamedNode};
use sparq_merkle_suite::columns::table::{encode, Table, BLANK, IRI, STRING};

fn credential(i: u8, facts: &str) -> Credential {
    columns::issue(
        &(licence(i, &[], false).document + facts),
        &issuer(i).method,
        &keypair_from_seed(&[i; 32]),
        [i; 32],
    )
    .unwrap()
}
fn forge(i: u8, facts: &str, edit: impl FnOnce(&mut Table)) -> Imported {
    let regular = Imported::import(&credential(i, facts)).unwrap();
    // The unchanged table must survive the round trip.
    let key = keypair_from_seed(&[i; 32]);
    let same = regular.forge(&key, [i; 32], |_| ());
    assert!(same.commits_to(&regular));
    regular.forge(&key, [i; 32], edit)
}
fn answer(q: &str, wallet: &[&Imported]) -> bool {
    let r = req(q, wallet.len() as u8);
    let p = evaluate(&r, wallet);
    assert!(valid(&local(r.shape().unwrap()), p.clone()), "{q}");
    p.statement.answer
}

const CATEGORY: usize = 4;
const ACCOUNT: usize = 1;
const NAME: usize = 5;
const AMOUNT: usize = 2;
const NEXT: usize = 8;

#[test]
fn an_unused_row_never_joins_a_group() {
    let fact = "<urn:s> <urn:payments:category> <urn:g> .\n";
    let grouped = |n: u32| {
        format!("ASK {{ {{ SELECT ?g (COUNT(*) AS ?n) {{ ?s :category ?g }} GROUP BY ?g }} FILTER(?n = {n}) }}")
    };
    // Small negative words are where a reserved key of an unused row could be.
    for word in (1..=20).map(|k| -Fr::from(k as u64)).chain([Fr::from(7)]) {
        for kind in [IRI, STRING] {
            let c = forge(1, fact, |t| {
                t.pages[CATEGORY][0][3] = word;
                t.pages[CATEGORY][0][4] = kind.into();
            });
            assert!(answer(&grouped(1), &[&c]));
            assert!(!answer(&grouped(2), &[&c]));
        }
    }
}

#[test]
fn an_unused_row_never_joins_a_live_one() {
    let fact = "<urn:s> <urn:payments:category> <urn:g> .\n";
    // The multiples that unused rows take as keys on either side of a join.
    for key in [1u64 << 20, (1 << 20) + 1] {
        for side in [0, 3] {
            let c = forge(1, fact, |t| t.pages[CATEGORY][0][side] = -Fr::from(key));
            assert!(!answer("ASK { ?s :category ?g . ?g :account ?a }", &[&c]));
            assert!(!answer("ASK { ?s :account ?g . ?s :category ?a }", &[&c]));
        }
    }
}

#[test]
fn a_scoped_word_is_neither_unbound_nor_unused() {
    let fact = "<urn:s> <urn:payments:account> <urn:a> .\n";
    let regular = Imported::import(&credential(1, fact)).unwrap();
    let count = |n: u32| {
        format!("ASK {{ {{ SELECT (COUNT(?a) AS ?n) {{ ?s :account ?a }} }} FILTER(?n = {n}) }}")
    };
    for k in 1..=5u64 {
        let c = forge(2, fact, |t| {
            for i in [0, 3] {
                t.pages[ACCOUNT][0][i] = -Fr::from(k);
                t.pages[ACCOUNT][0][i + 1] = BLANK.into();
            }
        });
        assert!(answer(&count(2), &[&regular, &c]));
        assert!(!answer(&count(1), &[&regular, &c]));
        assert!(!answer(&count(0), &[&regular, &c]));
    }
}

#[test]
fn a_blank_node_stays_inside_its_credential() {
    let regular = Imported::import(&credential(
        1,
        "_:b <urn:payments:account> <urn:a> .\n<urn:x> <urn:payments:amount> \"5\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
    ))
    .unwrap();
    let blank = regular.table().pages[ACCOUNT][0][0];
    let joined = "ASK { ?s :account ?a . ?s :next ?b }";
    let absent = "ASK { ?s :account ?a FILTER NOT EXISTS { ?s :next ?b } }";
    const NEXT: usize = 8;
    for kind in [IRI, BLANK] {
        for shift in -5..=5i64 {
            let c = forge(2, "<urn:s> <urn:payments:next> <urn:n> .\n", |t| {
                t.pages[NEXT][0][0] = blank + Fr::from(shift);
                t.pages[NEXT][0][1] = kind.into();
            });
            assert!(!answer(joined, &[&regular, &c]));
            assert!(answer(absent, &[&regular, &c]));
        }
    }
    // An IRI whose word is that of a literal does not join the literal.
    let five = encode(&Literal::from(5).into()).unwrap()[0];
    let c = forge(2, "<urn:s> <urn:payments:category> <urn:n> .\n", |t| {
        t.pages[CATEGORY][0][0] = five;
    });
    assert!(!answer(
        "ASK { ?x :amount ?v . ?v :category ?c }",
        &[&regular, &c]
    ));
    // A signed IRI word joins as before, whichever term it encodes.
    let x = encode(&NamedNode::new_unchecked("urn:x").into()).unwrap()[0];
    let c = forge(2, "<urn:s> <urn:payments:category> <urn:n> .\n", |t| {
        t.pages[CATEGORY][0][0] = x;
    });
    assert!(answer(
        "ASK { ?x :amount ?v . ?x :category ?c }",
        &[&regular, &c]
    ));
}

#[test]
fn an_identity_covers_the_value() {
    let fact = |s: &str, v: u32| {
        format!("<urn:{s}> <urn:payments:amount> \"{v}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n")
    };
    let regular = Imported::import(&credential(1, &fact("x", 50))).unwrap();
    let fifty = regular.table().pages[AMOUNT][0][3];
    let sum = |distinct: &str, n: u32| {
        format!("ASK {{ {{ SELECT (SUM(?v) AS ?t) {{ {{ SELECT {distinct} {{ ?s :amount ?v }} }} }} }} FILTER(?t = {n}) }}")
    };
    for (subject, what) in [("x", "?s ?v"), ("y", "DISTINCT ?v")] {
        let c = forge(2, &fact(subject, 7), |t| {
            t.pages[AMOUNT][0][3] = fifty;
            t.pages[AMOUNT][0][5] = 0.into();
        });
        for wallet in [[&regular, &c], [&c, &regular]] {
            assert!(answer(&sum(what, 50), &wallet));
        }
        let joined = "ASK { ?s :amount ?v . ?t :amount ?w FILTER(sameTerm(?v, ?w) && ?v != ?w) }";
        assert!(!answer(joined, &[&regular, &c]));
    }
}

// Names of one issuer that climb once around the field. Each sorts a little
// after the one before, and the last one is a regular early name.
#[test]
fn a_climb_does_not_hide_the_last_name() {
    // A full page. The licence has one name of its own. An unused row would
    // stop the climb, because its key is zero.
    const EACH: u64 = 16;
    let name = |s: &str| encode(&Literal::new_simple_literal(s).into()).unwrap();
    let (late, early) = (name("t"), name("c"));
    let fact = |s: u64, n: &str| format!("<urn:s{s}> <https://schema.org/name> \"{n}\" .\n");
    let regular = Imported::import(&credential(1, &fact(0, "t"))).unwrap();
    // The size of the field over the number of steps, rounded down.
    let steps = Fr::from(2 * EACH);
    let step = (1..2 * EACH)
        .map(|rest| -Fr::from(rest) / steps)
        .find(|step| step.into_bigint().num_bits() <= 249)
        .unwrap();
    let [first, second] = [0, EACH].map(|start| {
        let facts = (1..EACH).map(|s| fact(start + s, "d")).collect::<String>();
        forge(2, &facts, |t| {
            for (k, row) in (start + 1..=start + EACH).zip(&mut t.pages[NAME]) {
                row[5] = late[2] + step * Fr::from(k);
                if k == 2 * EACH {
                    row[3..6].copy_from_slice(&early);
                }
            }
        })
    });
    let q = |n: &str| {
        format!("ASK {{ {{ SELECT (?n AS ?m) {{ ?s <https://schema.org/name> ?n }} ORDER BY DESC(?n) LIMIT 1 }} FILTER(?m = \"{n}\") }}")
    };
    let honest = Imported::import(&credential(2, &fact(1, "c"))).unwrap();
    assert!(answer(&q("t"), &[&regular, &honest]));
    let r = req(&q("c"), 3);
    let plan = r.admit(r.verification_key).unwrap();
    let wallet = [&regular, &first, &second];
    let hidden = Relation::select(&r, &plan, &wallet, &Inputs::default())
        .is_ok_and(|p| valid(&local(r.shape().unwrap()), p.clone()) && p.statement.answer);
    assert!(!hidden);
}

// Joins compare the identity, the kind and the value of a cell. A released
// term stands for all three.
#[test]
fn a_released_term_covers_its_value() {
    let int = "<http://www.w3.org/2001/XMLSchema#integer>";
    let bool = "<http://www.w3.org/2001/XMLSchema#boolean>";
    let a = Imported::import(&credential(
        1,
        &format!(
            "<urn:n> <urn:payments:returned> \"true\"^^{bool} .\n\
             <urn:k> <urn:payments:q> \"cat\" .\n\
             <urn:k> <urn:payments:amount> \"100\"^^{int} .\n\
             <urn:k> <https://schema.org/name> \"t\" .\n"
        ),
    ))
    .unwrap();
    let facts = format!(
        "<urn:y> <urn:payments:next> <urn:n> .\n\
         <urn:y> <urn:payments:category> \"cat\" .\n\
         <urn:y> <urn:payments:amount> \"100\"^^{int} .\n\
         <urn:y> <https://schema.org/name> \"c\" .\n"
    );
    let name = |s: &str| encode(&Literal::new_simple_literal(s).into()).unwrap();
    let odd = forge(2, &facts, |t| {
        for page in [AMOUNT, CATEGORY, NEXT] {
            t.pages[page][0][5] = 5.into();
        }
        let row = t.pages[NAME].iter_mut().find(|row| row[3] == name("c")[0]);
        row.unwrap()[5] = name("zzz")[2];
    });
    let regular = Imported::import(&credential(2, &facts)).unwrap();
    for (q, rows) in [
        ("SELECT ?o { ?s :next ?o FILTER NOT EXISTS { ?o :returned true } }", 0),
        ("SELECT ?o { ?s :next ?o MINUS { ?o :returned true } }", 0),
        ("SELECT ?c { ?s :category ?c FILTER NOT EXISTS { ?t :q ?c } }", 0),
        ("SELECT DISTINCT ?o { { ?s :next ?o } UNION { ?o :returned true } }", 1),
        ("SELECT DISTINCT ?v { ?s :amount ?v }", 1),
        ("SELECT ?v { ?s :amount ?v FILTER(?v < 10) }", 0),
        ("SELECT ?v (COUNT(*) AS ?n) { ?s :amount ?v } GROUP BY ?v", 1),
        ("SELECT ?n { ?s <https://schema.org/name> ?n } ORDER BY DESC(?n) LIMIT 1", 1),
        ("CONSTRUCT { <urn:r> <urn:o> ?o } WHERE { ?s :next ?o FILTER NOT EXISTS { ?o :returned true } }", 0),
    ] {
        let r = req(q, 2);
        let plan = r.admit(r.verification_key).unwrap();
        let template = local(r.shape().unwrap());
        for flip in [false, true] {
            let wallet = |b| if flip { [b, &a] } else { [&a, b] };
            let p = evaluate(&r, &wallet(&regular));
            let select = p.statement.release.select.as_ref();
            assert!(select.is_none_or(|s| s.rows.len() == rows), "{q}");
            let columns = select.map_or(0, |s| s.variables.len());
            for word in 0..3 * columns * rows {
                let mut p = p.clone();
                let limit = p.statement.shape.program.as_ref().unwrap().limit;
                let words = &mut p.statement.release.words;
                let first = words.len() - limit * (1 + 3 * columns) + 1;
                words[first + word] += Fr::from(1);
                assert!(!valid(&template, p), "{q}");
            }
            assert!(valid(&template, p), "{q}");
            // No released bag stands for the odd credential.
            let odd = Relation::select(&r, &plan, &wallet(&odd), &Inputs::default());
            assert!(!odd.is_ok_and(|p| valid(&template, p)), "{q}");
        }
    }
}

// The number of blank nodes, and the rows without their labels.
fn unlabelled(rows: &[Vec<Option<Term>>]) -> (usize, Vec<Vec<Option<String>>>) {
    let mut labels = std::collections::HashSet::new();
    let mut rows = bag(rows);
    for term in rows.iter_mut().flatten().flatten() {
        if term.starts_with("_:") {
            labels.insert(std::mem::replace(term, "_:".into()));
        }
    }
    rows.sort();
    (labels.len(), rows)
}

#[test]
fn regular_terms_of_two_credentials_are_released() {
    let typed = |v: &str, t: &str| format!("\"{v}\"^^<http://www.w3.org/2001/XMLSchema#{t}>");
    let facts = |s: &str| {
        let objects = [
            typed("5", "integer"),
            typed("5.50", "decimal"),
            typed("05", "integer"),
            typed("true", "boolean"),
            typed("2009-05-23", "date"),
            typed("2009-05-23T02:02:03+01:00", "dateTime"),
            typed("2009-05-23T01:02:03", "dateTime"),
            typed("PT1H", "dayTimeDuration"),
            "\"abc\"".into(),
            "\"abc\"@en".into(),
            "\"a long name with a tag\"@en".into(),
            "\"a name of many letters\"".into(),
            "<urn:abc>".into(),
            "_:o".into(),
        ];
        let rows = objects.iter().enumerate();
        rows.map(|(i, o)| format!("<urn:{s}> <urn:p{i}> {o} .\n"))
            .collect::<String>()
            + &format!(
                "<urn:{s}> <urn:payments:category> \"abc\"@en .\n\
                 <urn:{s}> <urn:payments:account> _:q .\n\
                 _:q <urn:payments:account> <urn:w> .\n"
            )
    };
    let next = "<urn:x> <urn:payments:next> <urn:y> .\n";
    let docs = [(1, facts("x") + next), (2, facts("y"))].map(|(i, d)| credential(i, &d));
    let wallet = docs.each_ref().map(|d| Imported::import(d).unwrap());
    let data = columns::dataset(&[&docs[0], &docs[1]], &[8; 32], METHOD).unwrap();
    let nq = data.iter().map(|q| format!("{q} .\n")).collect::<String>();
    let graph = sparq_core::Graph::load_dataset(&nq, "nquads").unwrap();
    for q in [
        "SELECT ?p ?o { ?s ?p ?o }",
        "SELECT DISTINCT ?o { ?s ?p ?o }",
        "SELECT ?p ?o { <urn:x> ?p ?o FILTER(!ISBLANK(?o)) }",
        "SELECT ?s (YEAR(?o) AS ?y) { ?s <urn:p5> ?o }",
        "SELECT ?a { ?s :account ?a }",
        "SELECT ?n { ?s :next ?y OPTIONAL { ?s :amount ?n } }",
        "SELECT ?a ?c { { ?s :next ?a } UNION { ?s :category ?c } }",
        "SELECT ?c (COUNT(*) AS ?n) { ?s :category ?c } GROUP BY ?c",
        "SELECT ?g (COUNT(*) AS ?n) { GRAPH ?g { ?s :category ?c } } GROUP BY ?g",
        "CONSTRUCT { ?s <urn:c> ?o } WHERE { ?s :category ?o }",
        "CONSTRUCT { <urn:s> <urn:c> ?o } WHERE { ?s :account ?o }",
    ] {
        let r = req(q, 2);
        for order in [[0, 1], [1, 0]] {
            let p = evaluate(&r, &order.map(|i| &wallet[i]));
            if let Some(select) = &p.statement.release.select {
                let plain = sparq_engine::query(&graph, &labelled(&r.query)).unwrap();
                assert_eq!(unlabelled(&select.rows), unlabelled(&plain.rows), "{q}");
            } else {
                compare(&r, &graph, &p);
            }
            assert!(valid(&local(r.shape().unwrap()), p), "{q}");
        }
    }
}

#[test]
fn a_released_blank_node_has_no_value() {
    let fact = "<urn:s> <urn:payments:account> _:a .\n";
    let regular = Imported::import(&credential(1, fact)).unwrap();
    let second = Imported::import(&credential(2, fact)).unwrap();
    let odd = forge(2, fact, |t| t.pages[ACCOUNT][0][5] = 5.into());
    let r = req("SELECT ?a { ?s :account ?a }", 2);
    let template = local(r.shape().unwrap());
    let both = evaluate(&r, &[&regular, &second]);
    assert_eq!(
        both.statement.release.select.as_ref().unwrap().rows.len(),
        2
    );
    assert!(valid(&template, both));
    assert!(!valid(&template, evaluate(&r, &[&regular, &odd])));
}

#[test]
fn a_released_iri_keeps_its_kind() {
    let regular = Imported::import(&credential(
        1,
        "<urn:x> <urn:payments:amount> \"5\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
    ))
    .unwrap();
    // A subject IRI whose signed word encodes the literal 5. The holder
    // decodes it as that literal, which no regular dataset holds there.
    let five = encode(&Literal::from(5).into()).unwrap()[0];
    let c = forge(2, "<urn:s> <urn:payments:category> <urn:n> .\n", |t| {
        t.pages[CATEGORY][0][0] = five;
    });
    let r = req("SELECT ?s { ?s :category ?c }", 2);
    let p = evaluate(&r, &[&regular, &c]);
    let rows = &p.statement.release.select.as_ref().unwrap().rows;
    assert_eq!(rows, &[vec![Some(Literal::from(5).into())]]);
    assert!(!valid(&local(r.shape().unwrap()), p));
    // The unchanged table still proves.
    let r = req("SELECT ?s { ?s :category ?c }", 1);
    let c = forge(2, "<urn:s> <urn:payments:category> <urn:n> .\n", |_| ());
    assert!(valid(&local(r.shape().unwrap()), evaluate(&r, &[&c])));
}

#[test]
fn a_signed_literal_is_never_a_fresh_blank_node() {
    let q = "CONSTRUCT { <urn:out> :copy _:r . <urn:out> :copy ?v } WHERE { ?s :category ?v }";
    let r = req(q, 1);
    let t = local(r.shape().unwrap());
    let regular = forge(1, "<urn:s> <urn:payments:category> \"x\" .\n", |_| ());
    let p = evaluate(&r, &[&regular]);
    assert_eq!(p.statement.release.graph.as_ref().unwrap().len(), 2);
    assert!(valid(&t, p));
    // The word of the first minted label in the template, before scoping.
    for word in [33u64, 34] {
        let c = forge(1, "<urn:s> <urn:payments:category> \"x\" .\n", |t| {
            t.pages[CATEGORY][0][3] = Fr::from(word);
            t.pages[CATEGORY][0][4] = STRING.into();
        });
        let p = evaluate(&r, &[&c]);
        // The literal never merges with the blank node. Its word encodes no
        // term, so no released graph satisfies the relation.
        assert_eq!(p.statement.release.graph.as_ref().unwrap().len(), 2);
        assert!(!valid(&t, p));
    }
}

#[test]
fn two_names_with_one_value_cannot_hide_a_third_party_row() {
    let name = "<https://schema.org/name>";
    let honest = Imported::import(&credential(1, &format!("<urn:9> {name} \"a\" .\n"))).unwrap();
    let facts = ["<urn:1>", "<urn:2>"]
        .map(|s| format!("{s} {name} \"a\" .\n{s} {name} \"b\" .\n"))
        .concat();
    let word = |s: &str| encode(&Literal::new_simple_literal(s).into()).unwrap();
    // Everyone but the first name of each subject drops out. With real terms
    // the smaller of the two names is first both times and stays.
    let rest = |s: &str| {
        format!("{{ {{ {s} {name} ?x }} MINUS {{ SELECT ?x {{ {s} {name} ?x }} ORDER BY ?x LIMIT 1 }} }}")
    };
    let q = format!(
        "ASK {{ <urn:9> {name} ?x MINUS {} MINUS {} }}",
        rest("<urn:1>"),
        rest("<urn:2>")
    );
    let regular = Imported::import(&credential(2, &facts)).unwrap();
    assert!(answer(&q, &[&honest, &regular]));
    // Another identity with the value of "a", first in one group only.
    let odd = forge(2, &facts, |t| {
        let subject =
            |i: u8| encode(&NamedNode::new_unchecked(format!("urn:{i}")).into()).unwrap()[0];
        let page = &mut t.pages[NAME];
        page.sort_by_key(|row| {
            let first = if row[0] == subject(1) { "b" } else { "a" };
            (
                row[0] == Fr::from(0),
                row[0] != subject(1),
                row[3] != word(first)[0],
            )
        });
        for row in page.iter_mut().filter(|row| row[3] == word("b")[0]) {
            row[5] = word("a")[2];
        }
    });
    let r = req(&q, 2);
    let plan = r.admit(r.verification_key).unwrap();
    let p = Relation::select(&r, &plan, &[&honest, &odd], &Inputs::default());
    let hidden =
        p.is_ok_and(|p| valid(&local(r.shape().unwrap()), p.clone()) && !p.statement.answer);
    assert!(!hidden);
}

#[test]
fn signed_order_words_cannot_move_a_row_of_another_issuer() {
    use sparq_merkle_suite::columns::table::{quantity_key, subject_key};
    const AMOUNT: usize = 2;
    let xsd = "http://www.w3.org/2001/XMLSchema#";
    let issue = |i: u8, s: &str, value: &str| {
        let fact = format!("<urn:{s}> <urn:payments:amount> {value} .\n");
        let c = columns::issue_for(
            columns::NUMERIC_SCHEMA,
            &(licence(i, &[], false).document + &fact),
            &issuer(i).method,
            &keypair_from_seed(&[i; 32]),
            [i; 32],
            Default::default(),
        );
        Imported::import(&c.unwrap()).unwrap()
    };
    let integer = |n: &str| format!("\"{n}\"^^<{xsd}integer>");
    let decimal = |n: &str| format!("\"{n}\"^^<{xsd}decimal>");
    let words = |s: &str| subject_key(&NamedNode::new_unchecked(format!("urn:{s}"))).unwrap();
    // The rows of the answer in both orders of the credentials, or none if
    // the holder cannot prove one.
    let answers = |q: &str, a: &Imported, b: &Imported| {
        let mut r = req(q, 2);
        for k in &mut r.issuers {
            k.schema = columns::NUMERIC_SCHEMA;
        }
        if q.contains("?s LIMIT") {
            r = short_iris(r);
        }
        let t = local(r.shape().unwrap());
        [[a, b], [b, a]].map(|w| {
            let plan = r.admit(r.verification_key).unwrap();
            let p = Relation::select(&r, &plan, &w, &Default::default()).ok()?;
            let rows = p.statement.release.select.as_ref().unwrap().rows.clone();
            valid(&t, p).then_some(rows)
        })
    };
    let honest = issue(1, "b", &integer("1"));
    let other = issue(2, "z", &integer("1"));
    let sorted = "SELECT ?s { ?s :amount ?x } ORDER BY ?s LIMIT 1";
    let want = answers(sorted, &honest, &other);
    assert!(want[0].is_some() && want[0] == want[1]);
    for s in ["a", "b"] {
        let odd = other.forge(&keypair_from_seed(&[2; 32]), [2; 32], |t| {
            assert_eq!(t.subject_keys[AMOUNT][0], words("z"));
            t.subject_keys[AMOUNT][0] = words(s);
        });
        assert_eq!(answers(sorted, &honest, &odd), want, "{s}");
        // The same as a second key, after equal numbers.
        let second = "SELECT ?s { ?s :amount ?x } ORDER BY ?x ?s LIMIT 1";
        assert_eq!(answers(second, &honest, &odd), want, "{s}");
    }
    // An identity beyond 30 bytes does not show the order of the term.
    let long = issue(2, &"z".repeat(27), &integer("1"));
    assert_eq!(answers(sorted, &honest, &long), [None, None]);

    // Equal numbers of two spellings. Whatever the words say, both orders of
    // the credentials give one answer.
    let other = issue(2, "z", &decimal("1.0"));
    let one = Literal::new_typed_literal("1", oxrdf::vocab::xsd::INTEGER);
    let odd = other.forge(&keypair_from_seed(&[2; 32]), [2; 32], |t| {
        t.quantity_keys[AMOUNT][0] = quantity_key(&one).unwrap();
    });
    for q in [
        "SELECT ?x { ?s :amount ?x } ORDER BY ?x LIMIT 1",
        "SELECT (MIN(?x) AS ?m) { ?s :amount ?x }",
        "SELECT (MAX(?x) AS ?m) { ?s :amount ?x }",
    ] {
        for c in [&other, &odd] {
            let got = answers(q, &honest, c);
            assert!(got[0].is_some() && got[0] == got[1], "{q}");
        }
    }
}

// The query is false for regular tables of these facts. No proof may show it
// true with the odd one.
fn stays(q: &str, honest: &Imported, odd: &Imported) {
    let r = req(q, 2);
    let plan = r.admit(r.verification_key).unwrap();
    for slots in [[honest, odd], [odd, honest]] {
        let p = Relation::select(&r, &plan, &slots, &Inputs::default());
        let removed =
            p.is_ok_and(|p| p.statement.answer && valid(&local(r.shape().unwrap()), p.clone()));
        assert!(!removed, "{q}");
    }
}

#[test]
fn no_signed_string_comes_before_the_empty_one() {
    let name = "<https://schema.org/name>";
    let empty = Imported::import(&credential(1, &format!("<urn:9> {name} \"\" .\n"))).unwrap();
    let last = format!("\"{}\"", "\u{10ffff}".repeat(3));
    let highest = Imported::import(&credential(1, &format!("<urn:9> {name} {last} .\n"))).unwrap();
    let b = format!("<urn:1> {name} \"b\" .\n");
    let regular = Imported::import(&credential(2, &b)).unwrap();
    let base = Fr::from(columns::table::TEXT_BASE);
    // Values outside the range of a string, beside the identity that fits.
    let beyond = Fr::from(1u128 << 108);
    let far = Fr::from(2).pow([240]);
    for (honest, order, values) in [
        (&empty, "?x", [-Fr::from(1), -beyond, -far * Fr::from(8)]),
        (&highest, "DESC(?x)", [beyond, far, far * Fr::from(4)]),
    ] {
        let q = format!(
            "ASK {{ <urn:9> {name} ?x MINUS {{ SELECT ?x {{ ?s {name} ?x }} ORDER BY {order} LIMIT 1 }} }}"
        );
        assert!(!answer(&q, &[honest, &regular]));
        for value in values {
            let odd = forge(2, &b, |t| {
                t.pages[NAME][0][3] = base + value;
                t.pages[NAME][0][5] = value;
            });
            stays(&q, honest, &odd);
        }
    }
}

#[test]
fn no_signed_boolean_or_tagged_string_leaves_its_range() {
    let fact = |s: u8, o: &str| format!("<urn:{s}> <urn:payments:category> {o} .\n");
    let [no, yes] =
        ["false", "true"].map(|v| format!("\"{v}\"^^<http://www.w3.org/2001/XMLSchema#boolean>"));
    let [empty, b, last] = ["", "b", &"\u{10ffff}".repeat(3)].map(|v| format!("\"{v}\"@en"));
    let one = Fr::from(1);
    let beyond = Fr::from(1u128 << 108);
    // The row of the first credential comes first. The second one signs the
    // other term with a value on the far side of it.
    for (first, second, order, values) in [
        (&no, &yes, "?v", [-one, -beyond]),
        (&yes, &no, "DESC(?v)", [one + one, beyond]),
        (&empty, &b, "?v", [-one, -beyond]),
        (&last, &b, "DESC(?v)", [beyond, beyond + beyond]),
    ] {
        let row = format!(":category ?v BIND(IF(?v = {first}, \"first\", \"second\") AS ?x)");
        let q = format!(
            "ASK {{ <urn:9> {row} MINUS {{ SELECT ?x {{ ?s {row} }} ORDER BY {order} ?x LIMIT 1 }} }}"
        );
        let honest = Imported::import(&credential(1, &fact(9, first))).unwrap();
        let regular = Imported::import(&credential(2, &fact(1, second))).unwrap();
        assert!(!answer(&q, &[&honest, &regular]), "{q}");
        for value in values {
            let odd = forge(2, &fact(1, second), |t| t.pages[CATEGORY][0][5] = value);
            stays(&q, &honest, &odd);
        }
    }
}

#[test]
fn no_signed_tagged_string_takes_the_value_of_another() {
    let fact = |s: u8, o: &str| format!("<urn:{s}> <urn:payments:category> {o} .\n");
    let row = ":category ?v FILTER(?v = \"a\"@en || ?v = \"b\"@en) \
        BIND(IF(sameTerm(?v, \"a\"@en), \"second\", \"first\") AS ?x)";
    let q = format!(
        "ASK {{ <urn:9> {row} MINUS {{ SELECT ?x {{ ?s {row} }} ORDER BY ?v ?x LIMIT 1 }} }}"
    );
    let honest = Imported::import(&credential(1, &fact(9, "\"a\"@en"))).unwrap();
    for other in ["\"a\"@en", "\"b\"@en", "\"\"@en", "\"a\"@fr"] {
        let regular = Imported::import(&credential(2, &fact(1, other))).unwrap();
        assert!(!answer(&q, &[&honest, &regular]), "{other}");
    }
    let value = honest.table().pages[CATEGORY][0][5];
    let odd = forge(2, &fact(1, "\"b\"@en"), |t| t.pages[CATEGORY][0][5] = value);
    stays(&q, &honest, &odd);
    // The tie also holds inside one credential.
    let both = fact(9, "\"a\"@en") + &fact(1, "\"b\"@en");
    let one = |edit: &dyn Fn(&mut Table)| {
        let wallet = forge(1, &both, edit);
        let r = req(&q, 1);
        let plan = r.admit(r.verification_key).unwrap();
        Relation::select(&r, &plan, &[&wallet], &Inputs::default())
            .is_ok_and(|p| valid(&local(r.shape().unwrap()), p))
    };
    assert!(one(&|_| ()));
    assert!(!one(&|t| {
        for row in 0..2 {
            t.pages[CATEGORY][row][5] = value;
        }
    }));
}
