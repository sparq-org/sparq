//! `owl:hasKey` data keys match on the data VALUE of a literal, not its spelling.
//!
//! The oracle is [`LITERALS`]: a hand-written table giving each literal the OWL 2 data value it
//! denotes. The Direct Semantics key condition asks for ONE value both individuals have, so
//! identity decides: equal-but-not-identical values (`-0`/`0`, one instant in two offsets) and
//! values of disjoint value spaces (decimal/float/double) must not match.
#![cfg(all(feature = "abox", feature = "cdomain"))]

use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_reason_el::realize;
use std::collections::BTreeSet;

const PRE: &str = r#"
    @prefix : <http://ex/> .
    @prefix owl: <http://www.w3.org/2002/07/owl#> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
"#;

/// `(literal, value name)`: two literals denote the same value iff the names are equal. An empty
/// name marks a literal with no comparable value, which matches its own term only.
const LITERALS: &[(&str, &str)] = &[
    // Exact numerics share one value space.
    (r#"5"#, "5"),
    (r#""+05"^^xsd:integer"#, "5"),
    (r#""5.0"^^xsd:decimal"#, "5"),
    (r#""005.00"^^xsd:decimal"#, "5"),
    (r#""5"^^xsd:byte"#, "5"),
    (r#""5"^^xsd:unsignedInt"#, "5"),
    (r#"-5"#, "-5"),
    (r#""-5.0"^^xsd:decimal"#, "-5"),
    (r#"0"#, "0"),
    (r#""-0"^^xsd:integer"#, "0"),
    (r#""-0.0"^^xsd:decimal"#, "0"),
    (r#""0"^^xsd:nonPositiveInteger"#, "0"),
    (r#""5.50"^^xsd:decimal"#, "5.5"),
    (r#""+5.5"^^xsd:decimal"#, "5.5"),
    (r#"50"#, "50"),
    // Beyond every fixed-width representation.
    (
        r#""1000000000000000000000000000000000000000000000"^^xsd:integer"#,
        "1e45",
    ),
    (
        r#""1000000000000000000000000000000000000000000000.0"^^xsd:decimal"#,
        "1e45",
    ),
    (
        r#""1000000000000000000000000000000000000000000001"^^xsd:integer"#,
        "1e45+1",
    ),
    (r#""0.1"^^xsd:decimal"#, "0.1"),
    (
        r#""0.1000000000000000055511151231257827"^^xsd:decimal"#,
        "0.1+",
    ),
    // Doubles: a separate value space, rounded to the nearest double.
    (r#""5"^^xsd:double"#, "d5"),
    (r#""0.5E1"^^xsd:double"#, "d5"),
    (r#""0.1"^^xsd:double"#, "d0.1"),
    (
        r#""0.1000000000000000055511151231257827"^^xsd:double"#,
        "d0.1",
    ),
    (r#""0"^^xsd:double"#, "d0"),
    (r#""-0.0"^^xsd:double"#, "d-0"),
    (r#""-0"^^xsd:double"#, "d-0"),
    (r#""NaN"^^xsd:double"#, "dNaN"),
    (r#""INF"^^xsd:double"#, "dINF"),
    (r#""+INF"^^xsd:double"#, "dINF"),
    (r#""-INF"^^xsd:double"#, "d-INF"),
    // Floats: separate from both, rounded to the nearest float.
    (r#""5"^^xsd:float"#, "f5"),
    (r#""5.0"^^xsd:float"#, "f5"),
    (r#""16777216"^^xsd:float"#, "f2^24"),
    (r#""16777217"^^xsd:float"#, "f2^24"),
    (r#""0"^^xsd:float"#, "f0"),
    (r#""-0"^^xsd:float"#, "f-0"),
    (r#""NaN"^^xsd:float"#, "fNaN"),
    // Booleans.
    (r#"true"#, "true"),
    (r#""1"^^xsd:boolean"#, "true"),
    (r#"false"#, "false"),
    (r#""0"^^xsd:boolean"#, "false"),
    // dateTime: the timezone offset is part of the value.
    (r#""2024-01-01T00:00:00Z"^^xsd:dateTime"#, "t"),
    (r#""2024-01-01T00:00:00.000+00:00"^^xsd:dateTime"#, "t"),
    (r#""2023-12-31T24:00:00Z"^^xsd:dateTime"#, "t"),
    (r#""2024-01-01T00:00:00Z"^^xsd:dateTimeStamp"#, "t"),
    (r#""2024-01-01T01:00:00+01:00"^^xsd:dateTime"#, "t offset"),
    (r#""2024-01-01T00:00:00"^^xsd:dateTime"#, "t local"),
    (r#""2024-01-01T00:00:00.10Z"^^xsd:dateTime"#, "t.1"),
    (r#""2024-01-01T00:00:00.1Z"^^xsd:dateTime"#, "t.1"),
    (
        r#""2024-01-01T00:00:00.10000000000000000000000001Z"^^xsd:dateTime"#,
        "t.1+",
    ),
    // Strings and language-tagged strings (tags are case-insensitive).
    (r#""5""#, "s5"),
    (r#""5.0""#, "s5.0"),
    (r#""true""#, "strue"),
    (r#""5"@en"#, "s5@en"),
    (r#""5"@EN"#, "s5@en"),
    (r#""5"@fr"#, "s5@fr"),
    // Ill-typed.
    (r#"" 5"^^xsd:integer"#, ""),
    (r#""5.0"^^xsd:integer"#, ""),
    ("\"\u{a0}5\"^^xsd:decimal", ""),
    (r#""5 "^^xsd:decimal"#, ""),
    (r#""."^^xsd:decimal"#, ""),
    (r#""5E0"^^xsd:decimal"#, ""),
    (r#""-5"^^xsd:unsignedInt"#, ""),
    (r#""300"^^xsd:byte"#, ""),
    (r#"300"#, "300"),
    (r#"" 5"^^xsd:double"#, ""),
    (r#""inf"^^xsd:double"#, ""),
    (r#""nan"^^xsd:double"#, ""),
    (r#""TRUE"^^xsd:boolean"#, ""),
    (r#""true "^^xsd:boolean"#, ""),
    (r#""2024-01-01T00:00:00"^^xsd:dateTimeStamp"#, ""),
    (r#""2024-02-30T00:00:00Z"^^xsd:dateTime"#, ""),
    (r#""2024-03-01T00:00:00Z"^^xsd:dateTime"#, "march"),
    // Outside the OWL 2 datatype map: no value space to compare in.
    (r#""5"^^:custom"#, ""),
    (r#""05"^^:custom"#, ""),
    (r#""2024-01-01Z"^^xsd:date"#, ""),
    (r#""2024-01-01+00:00"^^xsd:date"#, ""),
];

/// The value literal `i` denotes, or its own spelling where it has none.
fn value(i: usize) -> &'static str {
    let (literal, name) = LITERALS[i];
    if name.is_empty() {
        literal
    } else {
        name
    }
}

/// The `owl:sameAs` pairs of `ttl` between the individuals `:i0 … :i{n-1}`.
fn merges(ttl: &str, n: usize) -> BTreeSet<(usize, usize)> {
    let (dict, triples) = Graph::parse_to_triples(&format!("{PRE}{ttl}"), "turtle").expect("parse");
    let ids: Vec<_> = (0..n)
        .map(|i| {
            dict.lookup(&Term::NamedNode(NamedNode::new_unchecked(format!(
                "http://ex/i{i}"
            ))))
        })
        .collect();
    let of = |id| {
        ids.iter()
            .position(|&x| x == id)
            .expect("only named individuals merge")
    };
    let r = realize(&dict, &triples);
    assert!(!r.is_inconsistent(), "{ttl}");
    r.same_as().iter().map(|&(a, b)| (of(a), of(b))).collect()
}

/// All ordered pairs of distinct `i, j < n` satisfying `same`.
fn pairs(n: usize, same: impl Fn(usize, usize) -> bool) -> BTreeSet<(usize, usize)> {
    (0..n)
        .flat_map(|i| (0..n).map(move |j| (i, j)))
        .filter(|&(i, j)| i != j && same(i, j))
        .collect()
}

#[test]
fn a_data_key_matches_exactly_the_literals_denoting_one_value() {
    let want = pairs(LITERALS.len(), |i, j| value(i) == value(j));
    let show = |set: Vec<&(usize, usize)>| {
        set.iter()
            .map(|&&(i, j)| (LITERALS[i].0, LITERALS[j].0))
            .collect::<Vec<_>>()
    };
    // `rdfs:label` assertions are not internalized, so only the asserted literals can match.
    for p in [":p", "rdfs:label"] {
        let mut ttl = format!("owl:Thing owl:hasKey ( {p} ) .\n");
        for (i, (literal, _)) in LITERALS.iter().enumerate() {
            ttl += &format!(":i{i} {p} {literal} .\n");
        }
        let got = merges(&ttl, LITERALS.len());
        assert!(
            got == want,
            "{p}\nunsound: {:?}\nmissing: {:?}",
            show(got.difference(&want).collect()),
            show(want.difference(&got).collect())
        );
    }
}

#[test]
fn an_ill_typed_literal_still_matches_its_own_term() {
    let ttl = r#":C owl:hasKey ( :p ) . :i0 a :C ; :p "x"^^xsd:integer . :i1 a :C ; :p "x"^^xsd:integer ."#;
    assert_eq!(merges(ttl, 2), BTreeSet::from([(0, 1), (1, 0)]));
}

#[test]
fn a_value_derived_through_the_tbox_matches_an_asserted_one() {
    // D ⊑ ∃p.{v}, so i1 has the value v in every model, as i0 does by assertion; i2 has another.
    for (derived, asserted) in [
        (r#""5.0"^^xsd:decimal"#, "5"),
        ("5.5", r#""5.50"^^xsd:decimal"#),
    ] {
        let ttl = format!(
            ":C owl:hasKey ( :p ) .
             :D rdfs:subClassOf [ owl:onProperty :p ; owl:hasValue {derived} ] .
             :i0 a :C ; :p {asserted} . :i1 a :C , :D . :i2 a :C ; :p 6 ."
        );
        assert_eq!(
            merges(&ttl, 3),
            BTreeSet::from([(0, 1), (1, 0)]),
            "{derived}"
        );
    }
}

#[test]
fn a_derived_range_wider_than_a_point_is_not_a_shared_value() {
    // Both members have SOME integer in [5, 6], not necessarily the same one.
    let ttl = r#":C owl:hasKey ( :p ) .
        :C rdfs:subClassOf [ owl:onProperty :p ; owl:someValuesFrom [ owl:onDatatype xsd:integer ;
            owl:withRestrictions ( [ xsd:minInclusive 5 ] [ xsd:maxInclusive 6 ] ) ] ] .
        :i0 a :C . :i1 a :C . :i2 a :C ; :p 5 ."#;
    assert_eq!(merges(ttl, 3), BTreeSet::new());
}

/// Random small ABoxes against a direct reading of the key condition: distinct NAMED members of
/// the key class sharing, on every key property, one data value or one named individual.
#[test]
fn random_aboxes_agree_with_a_brute_force_check_of_the_key_condition() {
    // Dense in near misses, so that random pairs often do and often do not share a value.
    let pool: Vec<usize> = LITERALS
        .iter()
        .enumerate()
        .filter(|(_, (l, _))| {
            ["5", "0\"", "true", "2024-01-01T"]
                .iter()
                .any(|s| l.contains(s))
        })
        .map(|(i, _)| i)
        .collect();
    let mut state = 0x4363_u64;
    let mut below = |n: usize| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as usize % n
    };
    let (mut merged, mut kept_apart) = (0, 0);
    for case in 0..400 {
        const N: usize = 5;
        // Property :p2 is an object property, :p0 and :p1 data properties.
        let key: Vec<usize> = (0..3).filter(|_| below(2) == 0).collect();
        let key = if key.is_empty() { vec![0] } else { key };
        let mut ttl = String::from(
            ":D rdfs:subClassOf :C , [ owl:onProperty :p0 ; owl:hasValue 5 ] .\n:C owl:hasKey (",
        );
        for p in &key {
            ttl += &format!(" :p{p}");
        }
        ttl += " ) .\n";
        // Per individual: None for a blank node or a non-member, else its values per property.
        let mut members: Vec<Option<[BTreeSet<&str>; 3]>> = Vec::new();
        // A few literals per case, so that values collide.
        let lits: Vec<usize> = (0..5).map(|_| pool[below(pool.len())]).collect();
        for i in 0..N {
            let named = below(6) != 0;
            let subject = if named {
                format!(":i{i}")
            } else {
                format!("_:i{i}")
            };
            let mut vals: [BTreeSet<&str>; 3] = Default::default();
            let member = match below(8) {
                0 => false,
                1 => {
                    ttl += &format!("{subject} a :D .\n");
                    vals[0].insert("5");
                    true
                }
                _ => {
                    ttl += &format!("{subject} a :C .\n");
                    true
                }
            };
            for (p, vals) in vals.iter_mut().enumerate() {
                for _ in 0..1 + below(2) {
                    if p < 2 {
                        let l = lits[below(lits.len())];
                        ttl += &format!("{subject} :p{p} {} .\n", LITERALS[l].0);
                        vals.insert(value(l));
                    } else {
                        let o = ["_:x", ":x", ":y", ":z"][below(4)];
                        ttl += &format!("{subject} :p{p} {o} .\n");
                        if o != "_:x" {
                            vals.insert(o);
                        }
                    }
                }
            }
            members.push((named && member).then_some(vals));
        }
        let want = pairs(N, |i, j| match (&members[i], &members[j]) {
            (Some(a), Some(b)) => key.iter().all(|&p| !a[p].is_disjoint(&b[p])),
            _ => false,
        });
        assert_eq!(merges(&ttl, N), want, "case {case}:\n{ttl}");
        merged += want.len();
        kept_apart +=
            pairs(N, |i, j| members[i].is_some() && members[j].is_some()).len() - want.len();
    }
    assert!(
        merged > 100 && kept_apart > 100,
        "{merged} merged, {kept_apart} kept apart"
    );
}

#[test]
fn decimal_intervals_only_merge_at_a_single_value() {
    for (high, shared) in [("5.50", true), ("5.51", false)] {
        let ttl = format!(
            ":C owl:hasKey (:p) .
             :C rdfs:subClassOf [ owl:onProperty :p ; owl:someValuesFrom [
                owl:onDatatype xsd:decimal ;
                owl:withRestrictions ([ xsd:minInclusive 5.5 ] [ xsd:maxInclusive {high} ])
             ] ] .
             :i0 a :C . :i1 a :C ."
        );
        assert_eq!(merges(&ttl, 2), pairs(2, |_, _| shared), "{high}");
    }
}
