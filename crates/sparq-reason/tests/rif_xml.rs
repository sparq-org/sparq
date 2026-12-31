//! RIF-Core documents in XML: every form of the dialect, and what is refused.
#![cfg(feature = "rif-xml")]

use sparq_reason::rif::{Atom, Builtin, Combination, Document, GraphError, Regime, RifError, Rule, Term};
use sparq_reason::rif_xml::{import, import_condition, import_with_closure, ImportError};

/// `iri:x` for a constant, `?x` for a variable; anything else is XML already.
fn t(term: &str) -> String {
    if let Some(name) = term.strip_prefix("iri:") {
        format!(r#"<Const type="http://www.w3.org/2007/rif#iri">http://ex/{name}</Const>"#)
    } else if let Some(name) = term.strip_prefix('?') {
        format!("<Var>{name}</Var>")
    } else {
        term.to_string()
    }
}

fn ts(terms: &[&str]) -> String {
    terms.iter().map(|x| t(x)).collect()
}

fn typed(datatype: &str, text: &str) -> String {
    format!(r#"<Const type="{datatype}">{text}</Const>"#)
}

fn int(n: i64) -> String {
    typed("http://www.w3.org/2001/XMLSchema#integer", &n.to_string())
}

fn uniterm(kind: &str, op: &str, args: &[&str]) -> String {
    format!(r#"<{kind}><op>{}</op><args ordered="yes">{}</args></{kind}>"#, t(op), ts(args))
}

fn atom(op: &str, args: &[&str]) -> String {
    uniterm("Atom", op, args)
}

fn external(kind: &str, name: &str, args: &[&str]) -> String {
    let space = if kind == "Atom" { "predicate" } else { "function" };
    let op = typed("http://www.w3.org/2007/rif#iri", &format!("http://www.w3.org/2007/rif-builtin-{space}#{name}"));
    format!("<External><content>{}</content></External>", uniterm(kind, &op, args))
}

fn all(tag: &str, formulas: &[&str]) -> String {
    let inner: String = formulas.iter().map(|f| format!("<formula>{f}</formula>")).collect();
    format!("<{tag}>{inner}</{tag}>")
}

fn quantified(tag: &str, vars: &[&str], formula: &str) -> String {
    let declare: String = vars.iter().map(|v| format!("<declare><Var>{v}</Var></declare>")).collect();
    format!("<{tag}>{declare}<formula>{formula}</formula></{tag}>")
}

fn implies(head: &str, body: &str) -> String {
    format!("<Implies><if>{body}</if><then>{head}</then></Implies>")
}

const NS: &str = r#"xmlns="http://www.w3.org/2007/rif#""#;

fn document(directives: &str, sentences: &[&str]) -> String {
    let inner: String = sentences.iter().map(|s| format!("<sentence>{s}</sentence>")).collect();
    format!("<Document {NS}>{directives}<payload><Group>{inner}</Group></payload></Document>")
}

fn read(sentences: &[&str]) -> Result<Vec<Rule>, ImportError> {
    import(document("", sentences).as_bytes()).map(|d| d.rules)
}

fn rules(sentences: &[&str]) -> Vec<Rule> {
    read(sentences).unwrap_or_else(|e| panic!("{e}: {sentences:?}"))
}

fn iri(name: &str) -> Term {
    Term::Iri(format!("http://ex/{name}"))
}

fn var(name: &str) -> Term {
    Term::Var(name.into())
}

fn relation(name: &str, args: &[Term]) -> Atom {
    Atom::Relation { name: iri(name), args: args.to_vec() }
}

/// A condition as the root of its own document.
fn condition(formula: &str) -> Result<Vec<Vec<Atom>>, ImportError> {
    let end = formula.find(['>', '/', ' ']).unwrap();
    let root = format!("{} {NS}{}", &formula[..end], &formula[end..]);
    import_condition(root.as_bytes()).map(|c| c.any)
}

#[test]
fn atoms_have_any_number_of_arguments_and_local_names() {
    let args = ["iri:a", "iri:b", "iri:c", "iri:d"];
    let terms = [iri("a"), iri("b"), iri("c"), iri("d")];
    for n in 0..=4 {
        assert_eq!(rules(&[&atom("iri:p", &args[..n])]), [Rule::fact(relation("p", &terms[..n]))]);
    }
    // `<args>` may be left out when there are none.
    let bare = format!("<Atom><op>{}</op></Atom>", t("iri:p"));
    assert_eq!(rules(&[&bare]), [Rule::fact(relation("p", &[]))]);
    let local = |name| typed("http://www.w3.org/2007/rif#local", name);
    let expected = Atom::Relation { name: Term::local("x"), args: vec![Term::local("y")] };
    assert_eq!(rules(&[&atom(&local("x"), &[&local("y")])]), [Rule::fact(expected)]);
    for op in [int(1), t("?p"), "<List/>".to_string()] {
        let error = read(&[&quantified("Forall", &["p"], &atom(&op, &["iri:a"]))]).unwrap_err();
        assert!(matches!(error, ImportError::MalformedXml(_) | ImportError::UndeclaredVariable { .. }), "{error}");
    }
}

#[test]
fn a_function_is_a_term_and_a_predicate_a_formula() {
    let sum = external("Expr", "numeric-add", &["?n", &int(1)]);
    let twice = external("Expr", "numeric-multiply", &[&sum, &int(2)]);
    let more = external("Atom", "numeric-greater-than", &[&twice, &int(60)]);
    let rule = implies(&atom("iri:old", &["?x", &sum]), &all("And", &[&more, &atom("iri:age", &["?x", "?n"])]));
    let call = |op, args: &[Term]| Term::External { op, args: args.to_vec() };
    let sum = call(Builtin::NumericAdd, &[var("n"), Term::int(1)]);
    let expected = Rule::implies(
        vec![relation("old", &[var("x"), sum.clone()])],
        vec![
            Atom::Builtin {
                op: Builtin::NumericGreaterThan,
                args: vec![call(Builtin::NumericMultiply, &[sum, Term::int(2)]), Term::int(60)],
            },
            relation("age", &[var("x"), var("n")]),
        ],
    );
    assert_eq!(rules(&[&quantified("Forall", &["x", "n"], &rule)]), [expected]);

    // In a list and in an equality.
    let len = external("Expr", "string-length", &["<Const>abc</Const>"]);
    let list = format!("<List><items>{len}</items></List>");
    let equal = format!("<Equal><left>{}</left><right>{list}</right></Equal>", t("?x"));
    let len = call(Builtin::StringLength, &[Term::string("abc")]);
    assert_eq!(
        condition(&quantified("Exists", &["x"], &equal)).unwrap(),
        [[Atom::Equal { left: var("__ex0"), right: Term::List(vec![len]) }]]
    );

    // A predicate has no value, and a sentence is no call.
    let predicate = external("Atom", "numeric-equal", &[&int(1), &int(1)]);
    assert!(matches!(read(&[&atom("iri:p", &[&predicate])]), Err(ImportError::UnrecognizedElement { .. })));
    let predicate = predicate.replace("Atom>", "Expr>");
    assert!(matches!(
        read(&[&atom("iri:p", &[&predicate])]),
        Err(ImportError::ValidationFailed(RifError::PredicateAsTerm { op: Builtin::NumericEqual }))
    ));
    assert!(matches!(read(&[&predicate]), Err(ImportError::UnrecognizedElement { .. })));
    // The name of a call is an IRI.
    let string = typed("http://www.w3.org/2001/XMLSchema#string", "http://www.w3.org/2007/rif-builtin-function#not");
    let call = format!("<External><content>{}</content></External>", uniterm("Expr", &string, &["iri:a"]));
    assert!(matches!(read(&[&atom("iri:p", &[&call])]), Err(ImportError::MalformedXml(_))));
}

#[test]
fn a_rule_may_have_no_quantifier() {
    let rule = implies(&atom("iri:q", &[]), &atom("iri:p", &[]));
    let expected = [Rule::implies(vec![relation("q", &[])], vec![relation("p", &[])])];
    assert_eq!(rules(&[&rule]), expected);
    assert_eq!(rules(&[&quantified("Forall", &[], &rule)]), expected);
}

/// `And` of nothing is true and `Or` of nothing is false, on their own and inside others.
#[test]
fn conditions_become_alternatives() {
    let (p, q, r) = (atom("iri:p", &[]), atom("iri:q", &[]), atom("iri:r", &[]));
    let [a, b, c] = ["p", "q", "r"].map(|n| relation(n, &[]));
    let or = |f: &[&str]| all("Or", f);
    let and = |f: &[&str]| all("And", f);
    let none: [Vec<Atom>; 0] = [];
    for (formula, want) in [
        (and(&[]), vec![vec![]]),
        (or(&[]), none.to_vec()),
        (and(&[&p, &or(&[])]), none.to_vec()),
        (and(&[&or(&[]), &p]), none.to_vec()),
        (or(&[&or(&[]), &p]), vec![vec![a.clone()]]),
        (or(&[&and(&[]), &p]), vec![vec![], vec![a.clone()]]),
        (and(&[&p, &and(&[&q, &r])]), vec![vec![a.clone(), b.clone(), c.clone()]]),
        (and(&[&or(&[&p, &q]), &r]), vec![vec![a.clone(), c.clone()], vec![b.clone(), c.clone()]]),
        (
            and(&[&or(&[&p, &q]), &or(&[&q, &r])]),
            vec![
                vec![a.clone(), b.clone()],
                vec![a.clone(), c.clone()],
                vec![b.clone(), b.clone()],
                vec![b.clone(), c.clone()],
            ],
        ),
    ] {
        assert_eq!(condition(&formula).unwrap(), want, "{formula}");
        let got: Vec<_> = rules(&[&implies(&r, &formula)]).into_iter().map(|r| r.body).collect();
        assert_eq!(got, want, "{formula}");
    }
}

#[test]
fn each_quantifier_has_variables_of_its_own() {
    let p = |x: &str| atom("iri:p", &[x]);
    let exists = |f: &str| quantified("Exists", &["x"], f);
    let one = |v: &str| relation("p", &[var(v)]);
    // Next to each other, inside each other, and with the name after the inner one ends.
    let formula = exists(&all("And", &[&p("?x"), &exists(&p("?x")), &p("?x")]));
    assert_eq!(condition(&formula).unwrap(), [[one("__ex0"), one("__ex1"), one("__ex0")]]);
    let formula = all("And", &[&exists(&p("?x")), &exists(&p("?x"))]);
    assert_eq!(condition(&formula).unwrap(), [[one("__ex0"), one("__ex1")]]);
    // A new name is no other name of the rule.
    let rule = implies(&p("?__ex0"), &all("And", &[&p("?__ex0"), &exists(&p("?x"))]));
    assert_eq!(rules(&[&quantified("Forall", &["__ex0"], &rule)])[0].body, [one("__ex0"), one("__ex1")]);
}

#[test]
fn a_variable_has_to_be_declared() {
    let undeclared = |r: Result<Vec<Rule>, ImportError>, name: &str| {
        assert!(matches!(&r, Err(ImportError::UndeclaredVariable { name: n }) if n == name), "{r:?}");
    };
    let p = atom("iri:p", &["?x"]);
    undeclared(read(&[&p]), "x");
    undeclared(read(&[&quantified("Forall", &["y"], &implies(&p, &p))]), "x");
    // A quantifier ends with its formula, and with its sentence.
    let exists = quantified("Exists", &["x"], &p);
    undeclared(read(&[&implies(&atom("iri:q", &[]), &all("And", &[&exists, &p]))]), "x");
    undeclared(read(&[&implies(&p, &exists)]), "x");
    undeclared(read(&[&quantified("Forall", &["x"], &implies(&p, &p)), &p]), "x");
    assert!(matches!(condition(&p), Err(ImportError::UndeclaredVariable { .. })));
    // Only `<Var>` declares one.
    for declare in ["<Const>x</Const>", "<Name>x</Name>", "x", "<Var>x</Var><Var>y</Var>"] {
        let rule = format!("<Forall><declare>{declare}</declare><formula>{}</formula></Forall>", implies(&p, &p));
        assert!(matches!(read(&[&rule]), Err(ImportError::MalformedXml(_))), "{declare}");
    }
    let text = ImportError::UndeclaredVariable { name: "x".into() }.to_string();
    assert!(text.contains("nothing declares the variable ?x"), "{text}");
}

#[test]
fn annotations_are_checked_and_have_no_meaning() {
    let id = format!("<id>{}</id>", t("iri:rule1"));
    let frame = format!("<Frame><object>{}</object><slot>{}</slot></Frame>", t("iri:rule1"), ts(&["iri:by", "iri:me"]));
    let some = [
        id.clone(),
        format!("<meta>{frame}</meta>"),
        format!("{id}<meta>{frame}</meta>"),
        format!("{id}<meta>{}</meta>", all("And", &[&frame, &frame])),
        "<meta><And/></meta>".to_string(),
    ];
    let plain = quantified("Forall", &["x"], &implies(&atom("iri:q", &["?x"]), &all("And", &[&atom("iri:p", &["?x"])])));
    let expected = import(document("", &[&plain]).as_bytes()).unwrap();
    for note in &some {
        // On every element for a document, a group, a formula or a term.
        let mut text = document("", &[&plain]);
        for tag in ["Group", "Forall", "Implies", "And", "Atom", "Var"] {
            text = text.replace(&format!("<{tag}>"), &format!("<{tag}>{note}"));
        }
        let text = text.replacen("<payload>", &format!("{note}<payload>"), 1);
        assert_eq!(import(text.as_bytes()).unwrap(), expected, "{text}");
    }
    let constant = format!(r#"<Const type="http://www.w3.org/2001/XMLSchema#integer">{id}7</Const>"#);
    assert_eq!(rules(&[&atom("iri:p", &[&constant])]), [Rule::fact(relation("p", &[Term::int(7)]))]);
    let q = atom("iri:q", &[]);
    for bad in [
        format!("<id>{}</id>", int(1)),
        "<id>x</id>".to_string(),
        format!("{id}{id}"),
        format!("<meta>{frame}</meta>{id}"),
        "<meta/>".to_string(),
        format!("<meta>{q}</meta>"),
        format!("<meta>{}</meta>", all("And", &[&q])),
        format!("<meta>{}</meta>", all("Or", &[&frame])),
        format!("<meta>{}</meta>", frame.replace(&t("iri:me"), &t("?x"))),
    ] {
        let sentence = q.replace("<Atom>", &format!("<Atom>{bad}"));
        assert!(read(&[&sentence]).is_err(), "{bad}");
    }
    // Elements that only hold another have none.
    assert!(read(&[&plain.replace("<if>", &format!("<if>{id}"))]).is_err());
}

#[test]
fn constants_keep_the_white_space_of_strings_only() {
    let xsd = "http://www.w3.org/2001/XMLSchema#";
    let of = |datatype: &str| match &rules(&[&atom("iri:p", &[&typed(datatype, " a\n ")])])[0].head[0] {
        Atom::Relation { args, .. } => args[0].clone(),
        other => panic!("{other:?}"),
    };
    for (datatype, text) in [
        ("http://www.w3.org/2001/XMLSchema#string", " a\n "),
        ("http://www.w3.org/2001/XMLSchema#normalizedString", " a\n "),
        ("http://www.w3.org/1999/02/22-rdf-syntax-ns#PlainLiteral", " a\n "),
        ("http://www.w3.org/2007/rif#local", " a\n "),
        ("http://ex/XMLSchema#integer", " a\n "),
    ] {
        assert_eq!(of(datatype), Term::Lit { lex: text.into(), datatype: datatype.into() });
    }
    for name in ["token", "language", "NCName", "integer", "hexBinary", "gYear", "dayTimeDuration", "dateTimeStamp"] {
        let datatype = format!("{xsd}{name}");
        assert_eq!(of(&datatype), Term::Lit { lex: "a".into(), datatype });
    }
    assert_eq!(of("http://www.w3.org/2007/rif#iri"), Term::Iri("a".into()));
    let tagged = r#"<Const xml:lang="en">a</Const>"#;
    assert!(matches!(read(&[&atom("iri:p", &[tagged])]), Err(ImportError::MalformedXml(_))));
}

/// An element that is out of place is never passed over.
#[test]
fn nothing_is_skipped() {
    let (p, a) = (atom("iri:p", &["iri:a"]), t("iri:a"));
    let frame = format!("<Frame><object>{a}</object><slot>{a}{a}</slot></Frame>");
    let member = format!("<Member><instance>{a}</instance><class>{a}</class></Member>");
    let subclass = format!("<Subclass><sub>{a}</sub><sup>{a}</sup></Subclass>");
    let equal = format!("<Equal><left>{a}</left><right>{a}</right></Equal>");
    let list = format!("<List><items>{a}</items></List>");
    let call = external("Atom", "numeric-equal", &[&int(1), &int(1)]);
    let implies = implies(&p, &all("And", &[&p, &frame, &member, &subclass, &equal, &call, &atom("iri:p", &[&list])]));
    let good = document("", &[&quantified("Forall", &["x"], &implies)]);
    assert!(import(good.as_bytes()).is_ok());
    // One more element at the end of any other.
    let mut tried = 0;
    for (at, _) in good.match_indices("</") {
        for extra in [a.as_str(), p.as_str(), "<rest/>", "<Naf/>"] {
            let bad = format!("{}{extra}{}", &good[..at], &good[at..]);
            let end = &good[at..at + good[at..].find('>').unwrap()];
            // An argument, a list item or a formula may well have a sibling.
            if extra == a && ["</args", "</items"].contains(&end) {
                continue;
            }
            tried += 1;
            assert!(import(bad.as_bytes()).is_err(), "{bad}");
        }
    }
    assert!(tried > 200, "{tried}");
    // A list has no tail in RIF-Core, and its items stand in `<items>`.
    for list in [format!("<List><items>{a}</items><rest>{a}</rest></List>"), format!("<List>{a}</List>")] {
        assert!(matches!(read(&[&atom("iri:p", &[&list])]), Err(ImportError::UnrecognizedElement { .. })));
    }
    assert_eq!(rules(&[&atom("iri:p", &["<List/>"])]), [Rule::fact(relation("p", &[Term::List(vec![])]))]);
}

/// Text and elements where XML or RIF has no place for them are not passed over.
#[test]
fn a_document_is_read_from_start_to_end() {
    let good = document("", &[&quantified("Forall", &["x"], &implies(&atom("iri:q", &["?x"]), &all("And", &[&atom("iri:p", &["?x"])])))]);
    let malformed = |text: &str| assert!(matches!(import(text.as_bytes()), Err(ImportError::MalformedXml(_))), "{text}");
    for around in ["", " \n\t\r\n", "<!-- no -->", "<?by hand?>"] {
        assert!(import(format!("{around}{good}{around}").as_bytes()).is_ok(), "{around}");
    }
    for extra in ["x", "&lt;", "<![CDATA[x]]>", "\u{a0}", &good, &format!("<Group {NS}/>")] {
        malformed(&format!("{good}{extra}"));
        malformed(&format!("{extra}{good}"));
    }
    // Every part of it is a document that stops early.
    let ends = good.char_indices().map(|(at, _)| at);
    ends.for_each(|end| malformed(&good[..end]));
    // White space may stand between elements, text only in some.
    let mut tried = 0;
    for (at, _) in good.match_indices('<').skip(1) {
        let [spaced, text] = [" \n", "x"].map(|more| format!("{}{more}{}", &good[..at], &good[at..]));
        let in_text = ["</Const>", "</Var>"].iter().any(|end| good[at..].starts_with(end));
        if !in_text {
            assert!(import(spaced.as_bytes()).is_ok(), "{spaced}");
            malformed(&text);
            tried += 1;
        }
    }
    assert!(tried > 30, "{tried}");
    // An element without others, and text beside another element.
    assert!(import(format!("<Document {NS}> </Document>").as_bytes()).is_ok());
    malformed(&format!("<Document {NS}>x</Document>"));
    malformed(&good.replace("</Const>", "<!-- no --><Var>y</Var></Const>"));
}

/// The same document, however its text is written.
#[test]
fn text_and_attributes_as_xml_has_them() {
    let string = "http://www.w3.org/2001/XMLSchema#string";
    let want = |text: &str| [Rule::fact(relation("p", &[Term::string(text)]))];
    for (written, text) in [
        ("a &lt; b &amp;&#x26; c", "a < b && c"),
        ("<![CDATA[a < b && c]]>", "a < b && c"),
        ("a<!-- no -->b<![CDATA[&amp;]]>&#65;", "ab&amp;A"),
        ("<![CDATA[<Const>é</Const>]]>", "<Const>é</Const>"),
    ] {
        assert_eq!(rules(&[&atom("iri:p", &[&typed(string, written)])]), want(text), "{written}");
    }
    // An attribute of another namespace is not the attribute, whatever its place.
    let start = format!("<Const type=\"{string}\">");
    for start in [
        format!("<Const xmlns:x=\"http://ex/\" x:type=\"http://ex/other\" type=\"{string}\">"),
        format!("<Const type=\"{string}\" x:type=\"http://ex/other\" xmlns:x=\"http://ex/\">"),
        format!("<Const xmlns:type=\"http://ex/\" type=\"{string}\">"),
        start.clone(),
    ] {
        assert_eq!(rules(&[&atom("iri:p", &[&format!("{start}a</Const>")])]), want("a"), "{start}");
    }
}

/// RIF gives each constant one context: it is a predicate or an individual.
#[test]
fn a_constant_has_one_context() {
    let frame = |o: &str, p: &str, v: &str| {
        format!("<Frame><object>{}</object><slot>{}{}</slot></Frame>", t(o), t(p), t(v))
    };
    let p = atom("iri:p", &["iri:a"]);
    let list = "<List><items><Const type=\"http://www.w3.org/2007/rif#iri\">http://ex/p</Const></items></List>";
    let call = external("Atom", "iri-string", &["iri:p", &typed("http://www.w3.org/2001/XMLSchema#string", "x")]);
    for other in [
        atom("iri:q", &["iri:p"]),
        atom("iri:q", &[list]),
        frame("iri:p", "iri:q", "iri:a"),
        frame("iri:a", "iri:p", "iri:a"),
        frame("iri:a", "iri:q", "iri:p"),
        format!("<Member><instance>{}</instance><class>{}</class></Member>", t("iri:a"), t("iri:p")),
    ] {
        let rule = implies(&atom("iri:r", &[]), &all("And", &[&other, &p]));
        for sentences in [&[p.as_str(), &other][..], &[&other, &p], &[&implies(&other, &p)], &[&rule]] {
            let error = read(sentences).unwrap_err();
            let named = matches!(&error, ImportError::TwoContexts { constant } if *constant == iri("p"));
            assert!(named, "{error}: {sentences:?}");
        }
    }
    assert!(matches!(read(&[&p, &implies(&atom("iri:q", &[]), &call)]), Err(ImportError::TwoContexts { .. })));
    // The number of arguments, another type, and a local constant of this name don't matter.
    let local = typed("http://www.w3.org/2007/rif#local", "http://ex/p");
    let text = typed("http://www.w3.org/2001/XMLSchema#string", "http://ex/p");
    assert_eq!(rules(&[&p, &atom("iri:p", &[]), &atom("iri:p", &["iri:a", "iri:b"]), &atom("iri:q", &[&local, &text])]).len(), 4);
    let question = |inner: &[&str]| {
        let and = all("And", inner).replacen('>', &format!(" {NS}>"), 1);
        import_condition(and.as_bytes())
    };
    assert!(question(&[&p, &atom("iri:q", &["iri:a"])]).is_ok());
    assert!(matches!(question(&[&p, &atom("iri:q", &["iri:p"])]), Err(ImportError::TwoContexts { .. })));
}

#[test]
fn a_named_argument_is_refused_by_its_name() {
    for slot in ["<slot><Name>who</Name><Const>x</Const></slot>", "<slot><Name><Const>who</Const></Name></slot>"] {
        for atom in [
            format!("<Atom><op>{}</op>{slot}</Atom>", t("iri:p")),
            format!("<Frame><object>{}</object>{slot}</Frame>", t("iri:a")),
        ] {
            let error = read(&[&atom]).unwrap_err();
            assert!(matches!(&error, ImportError::NamedArgUniterm { name } if name == "who"), "{error}");
        }
    }
}

fn import_of(location: &str, profile: &str) -> String {
    format!("<directive><Import><location>{location}</location>{profile}</Import></directive>")
}

#[test]
fn imported_rules_come_along_with_their_own_local_constants() {
    let local = typed("http://www.w3.org/2007/rif#local", "x");
    let fact = atom("iri:p", &[&local]);
    let imported = document("", &[&fact]);
    let load = |at: &str| at.starts_with("http://ex/").then(|| imported.clone().into_bytes());
    let core = "<profile>http://www.w3.org/2007/rif#Core</profile>";
    let written = [
        import_of("http://ex/1", ""),
        import_of("http://ex/1", core),
        import_of(&t("iri:1"), ""),
        import_of(" http://ex/1\n", &format!("<profile>{}</profile>", typed("http://www.w3.org/2007/rif#iri", "http://www.w3.org/2007/rif#Core"))),
    ];
    for directive in &written {
        let doc = import_with_closure(document(directive, &[&fact]).as_bytes(), load).unwrap();
        assert_eq!(doc.regime(), None);
        let [one, other] = doc.rules().rules.as_slice() else { panic!("{doc:?}") };
        assert_eq!(*one, Rule::fact(relation("p", &[Term::local("x")])));
        assert_eq!(*other, Rule::fact(relation("p", &[Term::local("x~1")])));
    }
    // Three documents have three constants.
    let two = document(&[import_of("http://ex/1", ""), import_of("http://ex/2", "")].concat(), &[&fact]);
    let doc = import_with_closure(two.as_bytes(), load).unwrap();
    let names: Vec<Rule> = ["x", "x~1", "x~2"].iter().map(|n| Rule::fact(relation("p", &[Term::local(*n)]))).collect();
    assert_eq!(*doc.rules(), Document { rules: names });

    let missing = document(&import_of("http://other/1", ""), &[]);
    let read = import_with_closure(missing.as_bytes(), load);
    for refused in [read.map(|read| read.rules().clone()), import(missing.as_bytes())] {
        assert!(matches!(refused, Err(ImportError::ImportDirective { location }) if location == "http://other/1"));
    }
    let bld = document(&import_of("http://ex/1", "<profile>http://www.w3.org/2007/rif#BLD</profile>"), &[]);
    assert!(matches!(import_with_closure(bld.as_bytes(), load), Err(ImportError::InconsistentImport { .. })));
}

/// Each document comes once, also where two import each other.
#[test]
fn imports_of_imports() {
    let of = |names: &[&str], fact: &str| {
        let directives: String = names.iter().map(|n| import_of(&format!("http://ex/{n}"), "")).collect();
        document(&directives, &[&atom(fact, &[])])
    };
    let load = |at: &str| {
        let text = match at {
            "http://ex/a" => of(&["b", "c"], "iri:a"),
            "http://ex/b" => of(&["c", "a"], "iri:b"),
            "http://ex/c" => of(&[], "iri:c"),
            _ => return None,
        };
        Some(text.into_bytes())
    };
    let read = import_with_closure(of(&["a"], "iri:start").as_bytes(), load).unwrap();
    let facts = ["start", "a", "b", "c"].map(|n| Rule::fact(relation(n, &[])));
    assert_eq!(read.rules().rules, facts);
    // A predicate of one document is an individual in another.
    let load_p = |_: &str| Some(of(&[], "iri:start").into_bytes());
    let start = document(&import_of("http://ex/p", ""), &[&atom("iri:q", &["iri:start"])]);
    let mixed = import_with_closure(start.as_bytes(), load_p);
    assert!(matches!(mixed, Err(ImportError::TwoContexts { constant }) if constant == iri("start")));
    let missing = import_with_closure(of(&["b", "d"], "iri:start").as_bytes(), load);
    assert!(matches!(missing, Err(ImportError::ImportDirective { location }) if location == "http://ex/d"));
}

const NOW: &str = "http://www.w3.org/ns/entailment/";
const DRAFT: &str = "http://www.w3.org/2007/rif-import-profile#";

/// Imports of the graphs at `http://ex/dir/0`, `http://ex/dir/1` … with these profiles.
fn graphs(profiles: &[&str], graph: &str) -> Result<Combination, ImportError> {
    let directive = |(i, p): (usize, &&str)| import_of(&format!("http://ex/dir/{i}"), &format!("<profile>{p}</profile>"));
    let directives: String = profiles.iter().enumerate().map(directive).collect();
    import_with_closure(document(&directives, &[]).as_bytes(), |at| at.starts_with("http://ex/dir/").then(|| graph.into()))
}

#[test]
fn graphs_in_every_syntax() {
    let turtle = "@prefix : <http://ex/> . <> :p <b> . :a :q _:b . _:b :n 1 .";
    let xml = "<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\" xmlns:x=\"http://ex/\">
        <rdf:Description rdf:about=\"\"><x:p rdf:resource=\"b\"/></rdf:Description>
        <rdf:Description rdf:about=\"http://ex/a\"><x:q rdf:parseType=\"Resource\">
          <x:n rdf:datatype=\"http://www.w3.org/2001/XMLSchema#integer\">1</x:n>
        </x:q></rdf:Description></rdf:RDF>";
    let lines = "<http://ex/dir/0> <http://ex/p> <http://ex/dir/b> .
        <http://ex/a> <http://ex/q> _:x . _:x <http://ex/n> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .";
    let frame = |o: &str, p: &str, v: &str| {
        let slot = format!("<slot>{}{v}</slot>", t(p));
        format!("<Frame><object>{o}</object>{slot}</Frame>")
    };
    let both = all("And", &[&frame(&t("iri:a"), "iri:q", &t("?x")), &frame(&t("?x"), "iri:n", &int(1))]);
    let links = frame(&t("iri:dir/0"), "iri:p", &t("iri:dir/b"));
    for start in ["", "\u{feff}", "  \n", "<?xml version=\"1.0\"?>\n", "<!-- made by hand -->"] {
        for graph in [turtle, xml, lines] {
            if start.starts_with('<') && graph != xml {
                continue;
            }
            let read = graphs(&[&format!("{NOW}Simple")], &format!("{start}{graph}")).unwrap();
            for question in [&links, &quantified("Exists", &["x"], &both)] {
                let question = question.replacen('>', " xmlns=\"http://www.w3.org/2007/rif#\">", 1);
                let question = import_condition(question.as_bytes()).unwrap();
                assert_eq!(read.entails(&question), Ok(Some(true)), "{start}{graph}");
            }
        }
    }
    for broken in ["<http://ex/a> <http://ex/p> .", "<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"></rdf:Rdf>"] {
        let refused = graphs(&[&format!("{NOW}Simple")], broken);
        assert!(matches!(&refused, Err(ImportError::MalformedGraph { location, .. }) if location == "http://ex/dir/0"), "{refused:?}");
    }
    let reserved = graphs(&[&format!("{NOW}Simple")], "<a> <b> \"c\"^^<http://www.w3.org/2007/rif#iri> .");
    assert!(matches!(reserved, Err(ImportError::Graph { error: GraphError::ReservedDatatype { .. }, .. })));
}

#[test]
fn the_strongest_profile_counts() {
    use Regime::{Rdf, Rdfs, Simple};
    for ns in [NOW, DRAFT] {
        let regime = |names: &[&str]| {
            let profiles: Vec<String> = names.iter().map(|n| format!("{ns}{n}")).collect();
            graphs(&profiles.iter().map(String::as_str).collect::<Vec<_>>(), "<a> <b> <c> .").map(|read| read.regime())
        };
        let (direct, full) = if ns == NOW { ("OWL-Direct", "OWL-RDF-Based") } else { ("OWL-DL", "OWL-Full") };
        for (names, want) in [
            (&["Simple"][..], Simple),
            (&["Generic"], Simple),
            (&["RDF"], Rdf),
            (&["RDFS"], Rdfs),
            (&["RDF", "Simple"], Rdf),
            (&["Simple", "RDFS", "RDF"], Rdfs),
            (&["Generic", "RDF"], Rdf),
        ] {
            assert_eq!(regime(names).unwrap(), Some(want), "{names:?}");
        }
        for names in [&["D"][..], &[direct], &[full], &["RDFS", "D"], &["Generic", direct], &["Simple", full], &["Simple", direct, full]] {
            let at = format!("http://ex/dir/{}", names.len() - 1);
            assert!(matches!(regime(names), Err(ImportError::UnsupportedProfile { location }) if location == at), "{names:?}");
        }
        for names in [["Simple", direct], [direct, "RDF"], ["RDFS", direct], [direct, "D"], ["Other", "Simple"]] {
            assert!(matches!(regime(&names), Err(ImportError::InconsistentImport { .. })), "{names:?}");
        }
    }
    // A graph that two documents import is there once.
    let twice = [import_of("http://ex/g", &format!("<profile>{NOW}Simple</profile>")), import_of("http://ex/g", &format!("<profile>{NOW}RDF</profile>"))];
    let read = import_with_closure(document(&twice.concat(), &[]).as_bytes(), |_| Some("[] <http://ex/p> 1 .".into())).unwrap();
    let ones = read.document().rules.iter().filter(|r| format!("{r:?}").contains("http://ex/p")).count();
    assert_eq!((read.regime(), ones), (Some(Rdf), 1));
    let missing = import_with_closure(document(&twice[0], &[]).as_bytes(), |_| None);
    assert!(matches!(missing, Err(ImportError::ImportDirective { .. })));
}
