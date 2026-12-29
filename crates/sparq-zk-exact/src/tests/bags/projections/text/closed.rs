use super::*;

mod bounds;
mod policy;

fn boolean(b: bool) -> Option<Term> {
    Some(Literal::from(b).into())
}

#[test]
fn closed_patterns_prove_typed_cells_and_bind_the_request() {
    let query = r#"SELECT (REGEX("abc","^abc$","") AS ?a)
        (REGEX("Abc","^a.*c$","i") AS ?b) (REPLACE("a1b2","[0-9]","x") AS ?c)
        (REGEX("ac","^a[0-9]+c$") AS ?d) (REGEX("a12","^a[0-9]{1,2}$") AS ?e) {}"#;
    let mut r = wide(query, columns::WIDE_SCHEMA);
    let report = r.explain();
    assert!(report.public_projection);
    // Leave room for the extra byte in false, so altered requests
    // cannot fail only because their result exceeds the cap.
    r.max_bytes = report.encoded_bytes as u32 + 1;
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let approved = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let expected = vec![
        boolean(true),
        boolean(true),
        literal("axbx"),
        boolean(false),
        boolean(true),
    ];
    let mut layout = None;
    for name in ["abc", "unrelated"] {
        let doc = issue(name, "", columns::WIDE_SCHEMA);
        let wallet = [Imported::import(&doc).unwrap()];
        let ev = approved
            .prove(&r, &r.domain, &wallet, |_| Some(0), |_, _| true)
            .unwrap();
        owner.verify(&r, &ev).unwrap();
        let sel = ev.select.as_ref().unwrap();
        assert_eq!(sel.variables, ["a", "b", "c", "d", "e"]);
        assert_eq!(sel.rows, std::slice::from_ref(&expected));
        let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
        let p = evaluate(&r, &[&wallet[0]]);
        compare(&r, &graph, &p);
        assert_eq!(p.statement.release.select.as_ref(), Some(sel));
        let t = local(r.shape().unwrap());
        assert!(valid(&t, p.clone()));
        let wrong = [
            boolean(false),
            boolean(false),
            literal("a1b2"),
            boolean(true),
            boolean(false),
        ];
        for (i, term) in wrong.into_iter().enumerate() {
            let mut changed = ev.clone();
            let row = changed.select.as_mut().unwrap();
            row.rows[0][i] = term;
            assert!(!valid(&t, repack(&p, row.clone())));
            assert!(owner.verify(&r, &changed).is_err());
        }
        for (from, to, same_answer) in [
            ("^abc$", "^abd$", false),
            ("^abc$", "^ab.$", true),
            (r#""^abc$","""#, r#""^abc$","i""#, true),
            (r#""^a.*c$","i""#, r#""^a.*c$","""#, false),
            (r#""x""#, r#""y""#, false),
        ] {
            let mut changed = r.clone();
            changed.query = r.query.replace(from, to);
            assert_ne!(r.query, changed.query);
            let report = changed.explain();
            assert!(
                report.public_projection && report.first_failure.is_none(),
                "{from}"
            );
            let ordinary = sparq_engine::query(&graph, &changed.query).unwrap();
            assert_eq!(ordinary.rows == sel.rows, same_answer, "{from}");
            assert!(owner.verify(&changed, &ev).is_err(), "{from}");
        }
        let mut altered = ev.clone();
        altered.commitment[0] ^= 1;
        assert!(owner.verify(&r, &altered).is_err());
        let mut altered = ev.clone();
        altered.proof[0] ^= 1;
        assert!(owner.verify(&r, &altered).is_err());
        let len = crate::service::presentation(&r, &ev).len();
        let mut public = ev;
        public.commitment.fill(0);
        public.proof.fill(0);
        let view = (len, crate::service::presentation(&r, &public));
        assert_eq!(layout.get_or_insert_with(|| view.clone()), &view);
    }
}

#[test]
fn closed_patterns_preserve_duplicates_errors_and_greedy_matches() {
    let doc = issue("unrelated", "", columns::WIDE_SCHEMA);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let wallet = Imported::import(&doc).unwrap();
    let query = r#"SELECT (REGEX(?s,"^a.c$") AS ?d)
        (REGEX(?s,"^a[0-9A-C]{2,}c?$","i") AS ?i)
        (REPLACE(?s,"[0-9]+","x") AS ?r)
        (REPLACE(?s,"^(ab){2}$","q","i") AS ?g)
        (REGEX(?s,"^a*") AS ?e) { VALUES ?s {"a\nc" "a\rc" "a12c" "a12c" "ABab" 7} }"#;
    let r = wide(query, columns::WIDE_SCHEMA);
    assert!(r.explain().public_projection);
    let p = evaluate(&r, &[&wallet]);
    compare(&r, &graph, &p);
    let expected = [
        (false, false, "a\nc", "a\nc"),
        (true, false, "a\rc", "a\rc"),
        (false, true, "axc", "a12c"),
        (false, true, "axc", "a12c"),
        (false, true, "ABab", "q"),
    ];
    let mut rows = vec![vec![None; 5]];
    for (dot, insensitive, replaced, group) in expected {
        rows.push(vec![
            boolean(dot),
            boolean(insensitive),
            literal(replaced),
            literal(group),
            boolean(true),
        ]);
    }
    let mut s = p.statement.release.select.clone().unwrap();
    assert_eq!(bag(&s.rows), bag(&rows));
    let t = local(r.shape().unwrap());
    assert!(valid(&t, p.clone()));
    // Move one copy to the next distinct row. Both the length and
    // the order of distinct rows must survive the redistribution.
    let mut changed = s.clone();
    let i = s
        .rows
        .windows(2)
        .position(|pair| pair[0] == pair[1])
        .unwrap();
    assert_eq!(s.rows[i][3], literal("a12c"));
    changed.rows[i + 1] = s.rows[i + 2].clone();
    assert_eq!(s.rows.len(), changed.rows.len());
    assert_ne!(bag(&s.rows), bag(&changed.rows));
    let distinct = |mut rows: Vec<Vec<Option<Term>>>| {
        rows.dedup();
        rows
    };
    assert_eq!(distinct(s.rows.clone()), distinct(changed.rows.clone()));
    assert!(!valid(&t, repack(&p, changed)));
    s.rows.pop();
    assert!(!valid(&t, repack(&p, s)));
}

#[test]
fn unsafe_patterns_and_private_uses_fail_before_setup() {
    for expr in [
        "REGEX('x','[z-a]')",
        "REGEX('x','[]')",
        "REGEX('x','[a-z]','i')",
        "REGEX('x','[H-J]','i')",
        "REGEX('x','[j-l]','i')",
        "REPLACE('x','[R-T]','a','i')",
        "REGEX('x','(Ki)+','i')",
        "REGEX('x','é','i')",
        "REGEX('x','[0-9]{5,2}')",
        "REGEX('x','x{129}')",
        "REGEX('x','x{,2}')",
        "REGEX('x','x{1,,2}')",
        "REGEX('x','x{+2}')",
        "REGEX('x','a**')",
        "REGEX('x','a$b')",
        "REGEX('x','(?i)x')",
        "REGEX('x','(a+)+')",
        "REGEX('x','^x$','m')",
        "REGEX('x','^x$',?flags)",
        "REGEX('x',?pattern)",
        "REPLACE('x','[0-9]*','a')",
        "REPLACE('x','^a{0,3}b?$','a')",
        "REPLACE('x','é*','a')",
        "REPLACE('x','^$','a')",
        "REPLACE('x','[a-z]','$1')",
        r#"REPLACE('x','[a-z]','\\')"#,
        "REPLACE('x','[a-z]',?replacement)",
    ] {
        let r = wide(&format!("SELECT ({expr} AS ?v) {{}}"), columns::WIDE_SCHEMA);
        let report = r.explain();
        assert!(report.first_failure.is_some(), "{expr}");
        assert_eq!(report.setup_bytes, 0, "{expr}");
    }
    for expr in [
        "REGEX(?name,'^abc$')",
        "REGEX(?name,'^a.*c$')",
        "REPLACE(?name,'[0-9]','x')",
    ] {
        let r = request_for(expr);
        assert!(r.explain().first_failure.is_some(), "{expr}");
        assert!(!r.explain().public_projection, "{expr}");
    }
}
