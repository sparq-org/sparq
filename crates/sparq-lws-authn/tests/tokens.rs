//! What a subject token may say, and which suite checks it.

use std::sync::Arc;

use oxrdf::{BlankNode, Literal, NamedNode, NamedOrBlankNode, Term, Triple};
use serde_json::{json, Map, Value};
use sparq_lws_authn::jose::{b64url, EcKey, Jws, MAX_TIME};
use sparq_lws_authn::{
    addressed_to, check_times, expansion_budget, is_uri, jwt_expires, parse_jwt, triple_bytes,
    Exchange, Suite, Suites, Verified, SKEW_SECS,
};

fn signed(claims: Value) -> Jws {
    Jws::parse(&EcKey::generate("k").sign_jws(Map::new(), &claims)).unwrap()
}

#[test]
fn the_expansion_budget_grows_with_the_document() {
    const MIB: usize = 1 << 20;
    assert_eq!(expansion_budget(0), MIB);
    assert_eq!(expansion_budget(100), MIB + 1600);
    assert_eq!(expansion_budget(usize::MAX), usize::MAX);
}

#[test]
fn a_triple_counts_the_bytes_of_all_its_terms() {
    let iri = |iri: &str| NamedNode::new(iri).unwrap();
    let size = |subject: NamedOrBlankNode, object: Term| {
        triple_bytes(&Triple::new(subject, iri("urn:p:12"), object))
    };
    let subject = || NamedOrBlankNode::from(iri("urn:s:1"));
    assert_eq!(size(subject(), iri("urn:o:123").into()), 7 + 8 + 9);
    let blank = BlankNode::new("b1234").unwrap();
    assert_eq!(size(blank.clone().into(), blank.into()), 5 + 8 + 5);
    let number = Literal::new_typed_literal("1234567890", iri("urn:type"));
    assert_eq!(size(subject(), number.into()), 7 + 8 + 10 + 8);
    let text = Literal::new_language_tagged_literal("four", "en-gb").unwrap();
    let datatype = text.datatype().as_str().len();
    assert_eq!(size(subject(), text.into()), 7 + 8 + 4 + datatype + 5);
}

/// A suite that takes `.1` and accepts nothing.
struct Named(&'static str, &'static [&'static str]);

#[async_trait::async_trait]
impl Suite for Named {
    fn name(&self) -> &'static str {
        self.0
    }

    fn token_types(&self) -> &[&'static str] {
        self.1
    }

    async fn verify(&self, _: &Exchange<'_>) -> Result<Verified, String> {
        Err("no".into())
    }
}

#[test]
fn every_token_type_has_one_suite() {
    let mut suites = Suites::default();
    assert!(suites.find("a").is_none());
    suites
        .register(Arc::new(Named("one", &["a", "b"])))
        .unwrap();
    suites.register(Arc::new(Named("two", &["c"]))).unwrap();
    let refused = suites.register(Arc::new(Named("three", &["d", "b"])));
    assert_eq!(
        refused.unwrap_err(),
        "suite three: subject token type b is already taken"
    );
    for (token_type, name) in [("a", "one"), ("b", "one"), ("c", "two")] {
        assert_eq!(suites.find(token_type).unwrap().name(), name);
    }
    assert!(
        suites.find("d").is_none(),
        "nothing of a refused suite stays"
    );
    let offered: Vec<_> = suites.iter().map(Suite::name).collect();
    assert_eq!(offered, ["one", "two"]);
    assert!(suites.iter().all(|s| s.identifier_types().is_empty()));
    assert_eq!(format!("{suites:?}"), r#"["one", "two"]"#);
}

#[test]
fn a_subject_token_names_the_algorithm_that_signed_it() {
    let token = |header: Value| {
        let part = |v: Value| b64url(v.to_string().as_bytes());
        parse_jwt(&format!("{}.{}.", part(header), part(json!({"sub": "a"}))))
    };
    assert_eq!(
        token(json!({"alg": "ES256"})).unwrap().claim_str("sub"),
        Some("a")
    );
    for none in ["none", "None", "NONE"] {
        assert_eq!(
            token(json!({"alg": none})).unwrap_err(),
            "alg none is refused"
        );
    }
    for header in [json!({}), json!({"alg": 1})] {
        assert_eq!(token(header).unwrap_err(), "the subject token names no alg");
    }
    for header in [json!([]), json!("ES256")] {
        assert_eq!(
            token(header).unwrap_err(),
            "the subject token is not a compact JWS"
        );
    }
}

/// Each time may be off by [`SKEW_SECS`] and by no second more.
#[test]
fn times_are_checked_to_the_second() {
    let now = 1_000_000;
    let check = |iat: i64, nbf: i64, exp: i64| {
        check_times(&signed(json!({"iat": iat, "nbf": nbf, "exp": exp})), now)
    };
    assert_eq!(check(now, now, now + 1), Ok(()));
    let (late, early) = (now + SKEW_SECS, now - SKEW_SECS);
    assert_eq!(check(late, late, early + 1), Ok(()));
    let failed = |reason: &str| Err(reason.to_owned());
    assert_eq!(check(now, now, early), failed("the credential has expired"));
    assert_eq!(check(late + 1, now, late), failed("iat lies in the future"));
    assert_eq!(
        check(now, late + 1, late),
        failed("the credential is not valid yet")
    );
    for (claims, reason) in [
        (json!({"iat": now}), "exp is required"),
        (json!({"exp": now + 1}), "iat is required"),
    ] {
        assert_eq!(check_times(&signed(claims), now), failed(reason));
    }
}

#[test]
fn the_last_check_allows_the_same_skew() {
    let expires = |expires| Verified {
        subject: String::new(),
        client: String::new(),
        expires,
    };
    let now = 1_000_000;
    assert!(expires(now - SKEW_SECS + 1).still_valid(now));
    assert!(!expires(now - SKEW_SECS).still_valid(now));
    assert!(!expires(i64::MIN).still_valid(i64::MIN), "no overflow");
    for (exp, whole) in [(json!(7), 7), (json!(7.25), 8), (json!(MAX_TIME), MAX_TIME)] {
        assert_eq!(jwt_expires(&signed(json!({"exp": exp}))), Ok(whole));
    }
    assert_eq!(
        jwt_expires(&signed(json!({}))),
        Err("exp is required".to_owned())
    );
}

#[test]
fn the_audience_names_this_server_with_or_without_a_slash() {
    let to = |aud: Value| addressed_to("https://as.example", &signed(json!({"aud": aud})));
    assert!(to(json!("https://as.example")));
    assert!(to(json!("https://as.example/")));
    assert!(to(json!([
        "https://other.example",
        1,
        "https://as.example/"
    ])));
    for other in [
        json!("https://as.example//"),
        json!("https://as.example/x"),
        json!("https://as.exampl"),
        json!(["https://other.example"]),
        json!([]),
        json!({"https://as.example": "https://as.example"}),
        Value::Null,
    ] {
        assert!(!to(other.clone()), "{other}");
    }
    let with_slash = signed(json!({"aud": "https://as.example/"}));
    assert!(addressed_to("https://as.example/", &with_slash));
    let nowhere = signed(json!({}));
    assert!(!addressed_to("https://as.example", &nowhere));
}

#[test]
fn an_identifier_is_an_absolute_iri_with_something_after_the_scheme() {
    for good in [
        "https://a.example/me#i",
        "urn:x",
        "did:key:zDn",
        "https://\u{e9}.example/%41",
    ] {
        assert!(is_uri(good), "{good}");
    }
    for bad in [
        "",
        "a",
        "urn:",
        ":x",
        "#me",
        "//a.example/",
        "urn:a b",
        "urn:%ZZ",
        "1a:b",
    ] {
        assert!(!is_uri(bad), "{bad}");
    }
}
