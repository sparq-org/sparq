#![cfg(feature = "rif-core")]

use sparq_core::dict::Dict;
use sparq_reason::reason_n3;
use sparq_reason::rif::{Atom, Builtin::*, Document, Rule, Term};
use std::collections::HashSet;

fn iri(s: &str) -> Term {
    Term::Iri(format!("urn:{s}"))
}

fn var(s: &str) -> Term {
    Term::Var(s.into())
}

fn frame(obj: Term, pred: Term, val: Term) -> Atom {
    Atom::Frame { obj, pred, val }
}

fn typed(lex: &str, dt: &str) -> Term {
    Term::Lit {
        lex: lex.into(),
        datatype: format!("http://www.w3.org/2001/XMLSchema#{dt}"),
    }
}

type Closure = HashSet<[oxrdf::Term; 3]>;

fn compare(doc: &Document) -> Result<Closure, ()> {
    let source = doc.to_n3_source().unwrap();
    let mut actual = Dict::new();
    actual.intern_iri("urn:unrelated");
    let mut reference = Dict::new();
    let terms = |d: &Dict, rows: Vec<[_; 3]>| -> Closure {
        rows.into_iter()
            .map(|row| row.map(|id| d.term(id)))
            .collect()
    };
    let got = doc
        .closure(&mut actual)
        .map(|r| terms(&actual, r))
        .map_err(|_| ());
    let expected = reason_n3(&mut reference, &source)
        .map(|r| terms(&reference, r))
        .map_err(|_| ());
    assert_eq!(got, expected, "{source}");
    got
}

#[test]
fn seeded_recursive_rules_and_all_builtins_match_the_chainer() {
    let mut seed = 0x1647_d12b_ae33_ba01u64;
    let mut pick = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed as usize) % n
    };
    let ops = [
        NumericEqual,
        NumericLessThan,
        NumericGreaterThan,
        NumericNotLessThan,
        NumericNotGreaterThan,
        NumericNotEqual,
        NumericAdd,
        NumericSubtract,
        NumericMultiply,
        NumericDivide,
        StringContains,
        StringStartsWith,
        StringEndsWith,
        StringConcat,
        StringLength,
        StringUpperCase,
        StringLowerCase,
        StringEncodeForUri,
        ListLength,
        ListContains,
        ListConcatenate,
    ];
    let pool = [
        Term::int(1),
        typed("1.0", "decimal"),
        typed("-0.0", "float"),
        typed("2.25E0", "double"),
        typed("NaN", "double"),
        typed("wrong", "integer"),
        Term::string("é/北 \"Z\""),
        Term::string(""),
        iri("non-numeric"),
    ];
    let mut witnessed = HashSet::new();
    for case in 0..20 {
        let mut doc = Document::new();
        let node = |i| iri(&format!("n{i}"));
        for i in 0..5 {
            let left = if i == 0 {
                Term::int(1)
            } else {
                pool[pick(pool.len())].clone()
            };
            let right = if i == 0 {
                typed("1.0", "decimal")
            } else {
                pool[pick(pool.len())].clone()
            };
            for (p, v) in [
                ("left", left),
                ("right", right),
                ("edge", node((i + 1) % 5)),
                ("edge", node(pick(5))),
            ] {
                doc.push(Rule::fact(frame(node(i), iri(p), v)));
            }
        }
        // The inverse rule reads and writes variable predicates. The recursive
        // join must become productive before any of the builtin rules can fire.
        for (p, v) in [("read", "edge"), ("write", "reach")] {
            doc.push(Rule::fact(frame(iri("cfg"), iri(p), iri(v))));
        }
        let (x, y, z) = (var("x"), var("y"), var("z"));
        doc.push(Rule::implies(
            vec![frame(y.clone(), var("q"), x.clone())],
            vec![
                frame(iri("cfg"), iri("read"), var("p")),
                frame(x.clone(), var("p"), y.clone()),
                frame(iri("cfg"), iri("write"), var("q")),
            ],
        ));
        let transitive = doc.rules.len();
        doc.push(Rule::implies(
            vec![frame(x.clone(), iri("reach"), z.clone())],
            vec![
                frame(x.clone(), iri("reach"), y.clone()),
                frame(y.clone(), iri("reach"), z.clone()),
            ],
        ));
        for op in ops {
            let mut body = vec![
                frame(x.clone(), iri("reach"), x.clone()),
                frame(x.clone(), iri("left"), var("a")),
                frame(x.clone(), iri("right"), var("b")),
            ];
            let a = if pick(3) == 0 {
                pool[pick(pool.len())].clone()
            } else {
                var("a")
            };
            let b = if pick(3) == 0 {
                pool[pick(pool.len())].clone()
            } else {
                var("b")
            };
            let result = if case == 0 {
                var("answer")
            } else {
                match pick(4) {
                    0 => Term::int(2),
                    1 => var("a"),
                    _ => var("answer"),
                }
            };
            let list = Term::List(vec![a.clone(), Term::int(0), b.clone()]);
            let args = match op {
                ListContains => vec![list, if pick(2) == 0 { a } else { var("b") }],
                ListLength => vec![list, result.clone()],
                ListConcatenate => {
                    let mut args = vec![list];
                    for _ in 0..pick(4) {
                        args.push(Term::List(vec![b.clone()]));
                    }
                    args.push(var("joined"));
                    body.push(Atom::Builtin { op, args });
                    body.push(Atom::Builtin {
                        op: ListContains,
                        args: vec![var("joined"), a],
                    });
                    vec![var("joined"), result.clone()]
                }
                StringLength | StringLowerCase | StringUpperCase | StringEncodeForUri => {
                    vec![a, result.clone()]
                }
                _ if op.is_filter() => vec![a, b],
                _ => vec![a, b, result.clone()],
            };
            body.push(Atom::Builtin {
                op: if op == ListConcatenate {
                    ListLength
                } else {
                    op
                },
                args,
            });
            let value = if op.is_filter() { iri("yes") } else { result };
            doc.push(Rule::implies(
                vec![frame(x.clone(), iri(&format!("{op:?}")), value)],
                body,
            ));
        }
        let expected = compare(&doc).unwrap();
        // The extra true premise keeps the same closure while forcing the
        // general kernel plan, including all of the builtin steps.
        doc.rules[transitive]
            .body
            .push(frame(iri("cfg"), iri("read"), iri("edge")));
        let actual = compare(&doc).unwrap();
        assert_eq!(actual, expected);
        for [_, p, _] in actual {
            if let oxrdf::Term::NamedNode(name) = p {
                witnessed.insert(name.into_string());
            }
        }
    }
    for _ in 0..20 {
        // Keep this probe independent of the transitive rule above, which
        // can send the entire document through the path evaluator.
        let n = pick(8) as i64 + 1;
        let key = match pick(3) {
            0 => typed(&format!("0{n}"), "integer"),
            1 => typed(&format!("{n}.0"), "decimal"),
            _ => typed("wrong", "integer"),
        };
        let (op, args) = match pick(3) {
            0 => (NumericAdd, vec![Term::int(n - 1), Term::int(1)]),
            1 => (NumericMultiply, vec![Term::int(1), Term::int(n)]),
            _ => (
                StringConcat,
                vec![Term::string(""), Term::string(n.to_string())],
            ),
        };
        let probe = function_key(op, args, key, pick(2) == 0, true);
        compare(&probe).unwrap();
    }
    for op in ops {
        assert!(
            witnessed.contains(&format!("urn:{op:?}")),
            "never derived a result for {op:?}"
        );
    }
}

#[test]
fn builtin_only_rule_binds_list_members_and_checks_repeated_outputs() {
    for b in [1, 2] {
        let mut doc = Document::new();
        doc.push(Rule::implies(
            vec![frame(iri("x"), iri("answer"), var("n"))],
            vec![Atom::Builtin {
                op: ListConcatenate,
                args: vec![
                    Term::List(vec![Term::int(1)]),
                    Term::List(vec![Term::int(b)]),
                    Term::List(vec![var("n"), var("n")]),
                ],
            }],
        ));
        let rows = compare(&doc).unwrap();
        assert_eq!(rows.is_empty(), b != 1);
    }
}

#[test]
fn stored_lists_and_reserved_rdf_terms_match_the_chainer() {
    let mut doc = Document::new();
    doc.push(Rule::fact(frame(
        iri("a"),
        iri("xs"),
        Term::List(vec![Term::int(1), iri("v")]),
    )));
    doc.push(Rule::implies(
        vec![frame(iri("a"), iri("n"), var("n"))],
        vec![
            frame(iri("a"), iri("xs"), var("l")),
            Atom::Builtin {
                op: ListLength,
                args: vec![var("l"), var("n")],
            },
        ],
    ));
    compare(&doc).unwrap();
}

#[test]
fn validation_alone_does_not_make_invalid_source_tokens_legal() {
    let mut doc = Document::new();
    doc.push(Rule::fact(frame(iri("has space"), iri("p"), iri("v"))));
    assert!(compare(&doc).is_err());
}

#[test]
fn operator_prefixes_in_iri_references_match_the_lexer() {
    for name in ["=", "=p", "-", "-p", "<", ">", "!", "^", "=>", "<=", "<-"] {
        for pos in 0..3 {
            let mut terms = [iri("s"), iri("p"), iri("o")];
            terms[pos] = Term::Iri(name.into());
            let [s, p, o] = terms;
            let mut doc = Document::new();
            doc.push(Rule::fact(frame(s, p, o)));
            let result = compare(&doc);
            // `<=p>` and `<-p>` are IRIs in every position, not arrows.
            if matches!(name, "=" | "=p" | "-" | "-p") {
                assert_eq!(result.map(|rows| rows.len()), Ok(1), "{name} position {pos}");
            }
        }
    }
}

#[test]
fn computed_lists_supply_virtual_cells_before_storage() {
    let mut doc = Document::new();
    let rdf = |name: &str| Term::Iri(format!("http://www.w3.org/1999/02/22-rdf-syntax-ns#{name}"));
    doc.push(Rule::implies(
        vec![frame(iri("s"), iri("last"), var("x"))],
        vec![
            Atom::Builtin {
                op: ListConcatenate,
                args: vec![Term::List(vec![Term::int(1), Term::int(2)]), var("l")],
            },
            frame(var("l"), rdf("rest"), var("tail")),
            frame(var("tail"), rdf("first"), var("x")),
        ],
    ));
    let rows = compare(&doc).unwrap();
    assert_eq!(rows.len(), 1);
}

#[test]
fn computed_list_reaching_a_fact_is_expanded_once() {
    let mut doc = Document::new();
    doc.push(Rule::implies(
        vec![
            frame(iri("x"), iri("p"), var("l")),
            frame(iri("y"), iri("q"), var("l")),
        ],
        vec![Atom::Builtin {
            op: ListConcatenate,
            args: vec![Term::List(vec![iri("item")]), var("l")],
        }],
    ));
    let rows = compare(&doc).unwrap();
    let heads: Vec<_> = rows
        .iter()
        .filter(|[s, _, _]| s.is_named_node())
        .map(|r| &r[2])
        .collect();
    assert_eq!(heads.len(), 2);
    assert!(heads[0].is_blank_node());
    assert_eq!(heads[0], heads[1]);
}

#[test]
fn data_list_cells_are_visible_to_a_builtin() {
    let rdf = |name: &str| Term::Iri(format!("http://www.w3.org/1999/02/22-rdf-syntax-ns#{name}"));
    let mut doc = Document::new();
    doc.push(Rule::fact(frame(iri("l"), rdf("first"), iri("value"))));
    doc.push(Rule::fact(frame(iri("l"), rdf("rest"), rdf("nil"))));
    doc.push(Rule::implies(
        vec![frame(iri("x"), iri("p"), var("n"))],
        vec![Atom::Builtin {
            op: ListLength,
            args: vec![iri("l"), var("n")],
        }],
    ));
    let rows = compare(&doc).unwrap();
    assert!(rows.iter().any(|[_, p, n]| p.to_string() == "<urn:p>"
        && matches!(n, oxrdf::Term::Literal(v) if v.value()=="1")));
}

#[test]
fn function_output_is_a_key_in_the_next_pattern() {
    let mut doc = Document::new();
    for (key, value) in [(1, "no"), (3, "yes")] {
        doc.push(Rule::fact(frame(Term::int(key), iri("name"), iri(value))));
    }
    doc.push(Rule::implies(
        vec![frame(iri("x"), iri("answer"), var("which"))],
        vec![
            Atom::Builtin {
                op: StringLength,
                args: vec![Term::string("abc"), var("n")],
            },
            frame(var("n"), iri("name"), var("which")),
        ],
    ));
    let rows = compare(&doc).unwrap();
    let answers: Vec<_> = rows
        .iter()
        .filter(|[_, p, _]| p.to_string() == "<urn:answer>")
        .collect();
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0][2].to_string(), "<urn:yes>");
}

fn function_key(
    op: sparq_reason::rif::Builtin,
    mut args: Vec<Term>,
    key: Term,
    subject: bool,
    derived: bool,
) -> Document {
    let mut doc = Document::new();
    let pair = |k, w| {
        if subject {
            frame(k, iri("p"), w)
        } else {
            frame(w, iri("p"), k)
        }
    };
    if derived {
        doc.push(Rule::fact(frame(iri("ok"), iri("p0"), key)));
        doc.push(Rule::implies(
            vec![pair(var("k"), var("o"))],
            vec![frame(var("o"), iri("p0"), var("k"))],
        ));
    } else {
        doc.push(Rule::fact(pair(key, iri("ok"))));
    }
    doc.push(Rule::fact(frame(iri("s"), iri("k"), iri("s"))));
    args.push(var("n"));
    doc.push(Rule::implies(
        vec![frame(iri("s"), iri("hit"), var("w"))],
        vec![Atom::Builtin { op, args }, pair(var("n"), var("w"))],
    ));
    doc
}

/// A result joins with a fact that writes the same value in another way, whether the fact is
/// stated or derived.
#[test]
fn results_join_with_facts_by_value() {
    let int = Term::int;
    let text = |s: &str| Term::string(s);
    let three = || typed("03", "integer");
    for (op, args, key) in [
        (NumericAdd, vec![int(1), int(2)], three()),
        (NumericSubtract, vec![int(4), int(1)], typed("3.0", "decimal")),
        (NumericMultiply, vec![int(3), int(1)], typed("+3", "byte")),
        (NumericDivide, vec![int(6), int(2)], three()),
        (StringConcat, vec![text("3"), text("")], typed("3", "token")),
        (ListLength, vec![Term::List(vec![int(0); 3])], three()),
        (StringLength, vec![text("abc")], three()),
        (StringLowerCase, vec![text("A")], typed("a", "NCName")),
        (StringUpperCase, vec![text("a")], typed("A", "Name")),
        (StringEncodeForUri, vec![text("3")], typed("3", "token")),
        (ListConcatenate, vec![Term::List(vec![int(3)])], Term::List(vec![three()])),
    ] {
        for subject in [true, false] {
            for derived in [true, false] {
                let doc = function_key(op, args.clone(), key.clone(), subject, derived);
                let rows = compare(&doc).unwrap();
                let hit = rows.iter().any(|[_, p, _]| p.to_string() == "<urn:hit>");
                assert!(hit, "{op:?} {subject} {derived}");
            }
        }
    }
    // Not a value: `1.0E0` is no decimal.
    let doc = function_key(NumericAdd, vec![int(0), int(1)], typed("1.0E0", "double"), true, false);
    assert!(!compare(&doc).unwrap().iter().any(|[_, p, _]| p.to_string() == "<urn:hit>"));
}

#[test]
fn rdf_nil_and_nested_lists_can_feed_builtins() {
    let mut doc = Document::new();
    let nil = Term::Iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#nil".into());
    doc.push(Rule::implies(
        vec![frame(iri("s"), iri("size"), var("n"))],
        vec![
            Atom::Builtin {
                op: ListConcatenate,
                args: vec![nil.clone(), Term::List(vec![nil]), var("l")],
            },
            Atom::Builtin {
                op: ListLength,
                args: vec![var("l"), var("n")],
            },
        ],
    ));
    let rows = compare(&doc).unwrap();
    assert!(rows
        .iter()
        .any(|[_, _, t]| matches!(t, oxrdf::Term::Literal(l) if l.value() == "1")));
}

#[test]
fn virtual_cells_require_the_predicate_to_be_bound() {
    let mut doc = Document::new();
    doc.push(Rule::implies(
        vec![frame(iri("s"), var("p"), iri("seen"))],
        vec![
            Atom::Builtin {
                op: ListConcatenate,
                args: vec![Term::List(vec![iri("item")]), var("l")],
            },
            frame(var("l"), var("p"), var("v")),
        ],
    ));
    assert!(compare(&doc).unwrap().is_empty());
    doc.rules[0]
        .body
        .insert(0, frame(iri("cfg"), iri("get"), var("p")));
    for name in ["first", "rest"] {
        let prop = Term::Iri(format!("http://www.w3.org/1999/02/22-rdf-syntax-ns#{name}"));
        doc.push(Rule::fact(frame(iri("cfg"), iri("get"), prop)));
    }
    let rows = compare(&doc).unwrap();
    let predicates: HashSet<_> = rows
        .iter()
        .filter(|row| row[0].to_string() == "<urn:s>")
        .map(|r| r[1].to_string())
        .collect();
    assert_eq!(
        predicates,
        ["first", "rest"]
            .map(|name| format!("<http://www.w3.org/1999/02/22-rdf-syntax-ns#{name}>"))
            .into_iter()
            .collect()
    );
}

#[test]
fn reserved_predicate_in_a_frame_keeps_its_n3_meaning() {
    let mut doc = Document::new();
    doc.push(Rule::implies(
        vec![frame(iri("s"), iri("p"), iri("yes"))],
        vec![frame(
            Term::int(1),
            Term::Iri("http://www.w3.org/2000/10/swap/math#lessThan".into()),
            Term::int(2),
        )],
    ));
    assert_eq!(compare(&doc).unwrap().len(), 1);
}

#[test]
fn source_sensitive_names_and_empty_conclusions_keep_their_n3_meaning() {
    let mut doc = Document::new();
    doc.push(Rule::fact(frame(iri(r"\u0061"), iri("p"), iri("v"))));
    doc.push(Rule::implies(
        vec![frame(iri("s"), iri("answer"), var("x@de"))],
        vec![frame(iri("a"), iri("p"), var("x@de"))],
    ));
    let rows = compare(&doc).unwrap();
    assert!(rows
        .iter()
        .any(|[_, p, v]| p.to_string() == "<urn:answer>" && v.to_string() == "<urn:v>"));
    let mut empty = Document::new();
    empty.push(Rule::implies(
        vec![],
        vec![frame(iri("a"), iri("p"), iri("b"))],
    ));
    assert!(compare(&empty).is_err());
}

#[test]
fn list_arguments_share_the_formula_nesting_limit() {
    // The enclosing premise and the list of arguments take two of the parser's 64 levels.
    for depth in [62, 63] {
        let list = (0..depth).fold(iri("v"), |t, _| Term::List(vec![t]));
        let mut doc = Document::new();
        doc.push(Rule::implies(
            vec![frame(iri("s"), iri("n"), var("n"))],
            vec![Atom::Builtin {
                op: ListLength,
                args: vec![list, var("n")],
            }],
        ));
        let result = compare(&doc);
        if depth == 62 {
            assert_eq!(result.unwrap().len(), 1);
        } else {
            assert!(result.is_err());
        }
    }
}
