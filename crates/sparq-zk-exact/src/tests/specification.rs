//! The test vectors of the two exact method specifications that depend on the profile
//! or on the compiled matrices. A new profile changes them all: the test then prints
//! the values that the text has to give.

use super::registry::Authority;
use super::*;
use crate::pq::encode_field;
use crate::statement::{commit, Statement};
use crate::{Condition, Pseudonym, SignedStatus, Snapshot, StatusList, StatusPolicy};
use ark_ff::PrimeField;
use columns::{registry::Registry, Purpose};
use sha2::{Digest as _, Sha256};

const EXACT: &str = include_str!("../../../../site/specs/zksparql-exact-method.typ");
const PQ: &str = include_str!("../../../../site/specs/zksparql-exact-pq-method.typ");
const Q: &str = "ASK { ?s <https://schema.org/birthDate> ?d FILTER(?d <= \"2009-05-23\"^^<http://www.w3.org/2001/XMLSchema#date>) }";
const LIST: &str = "https://example.org/list";

fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn field(text: &str) -> Fr {
    let byte = |i| u8::from_str_radix(&text[2 * i..][..2], 16).unwrap();
    Fr::from_be_bytes_mod_order(&std::array::from_fn::<_, 32, _>(byte))
}

/// The request of Appendix A.
fn request_for(query: &str) -> Request {
    let mut r = request([9; 32]);
    r.query = query.into();
    r.issuers.truncate(1);
    r
}

fn select(variable: &str, rows: usize) -> Option<Select> {
    Some(Select {
        variables: vec![variable.into()],
        rows: vec![vec![Some(oxrdf::Literal::from(1).into())]; rows],
    })
}

/// The statement for a table, or without one for a truth value or an empty table.
fn statement(r: &Request, answer: bool, table: Option<Select>) -> Statement {
    let release = match r.shape().unwrap().program {
        None => Default::default(),
        Some(p) if table.is_some() => p.release(table).unwrap(),
        Some(p) => p.blank(),
    };
    let d = field("164f8c7b4da402398a783896870f9ceddcf2e3336b865a11d7f95c95bdd50a80");
    let plan = r.admit(r.verification_key).unwrap();
    Statement::new(r, &plan, answer, commit(d, 1u64.into()), release)
}

struct Text {
    spec: &'static str,
    wrong: Vec<String>,
}

impl Text {
    fn has(&mut self, name: &str, value: String) {
        if !self.spec.contains(&value) {
            self.wrong.push(format!("{name}: {value}"));
        }
    }
    fn has_statement(&mut self, name: &str, s: &Statement, inputs: usize) {
        assert_eq!(s.public().len(), inputs, "{name}");
        let context = s.context.map(|w| hex(&encode_field(w)[16..])).concat();
        self.has(&format!("{name}, Ctx"), context);
        self.has(&format!("{name}, b"), hex(encode_field(s.digest())));
        let first = encode_field(s.authorizations()[0]);
        self.has(&format!("{name}, auth₀"), hex(first));
    }
}

#[test]
fn the_vectors_of_the_exact_method_are_current() {
    let mut text = Text {
        spec: EXACT,
        wrong: vec![],
    };
    let r = request_for(Q);
    let s = statement(&r, true, None);
    text.has("K.x", hex(encode_field(s.commitment.x)));
    text.has_statement("base", &s, 25);
    let template = crate::artifacts::local(r.shape().unwrap());
    text.has("size", format!("v={},", template.variables));
    text.has("matrix digest", hex(template.digest()));

    let mut wide = request_for(&format!(
        "SELECT ?x WHERE {{ VALUES ?x {{ {} }} }}",
        ["1"; 50].join(" ")
    ));
    (wide.max_results, wide.max_bytes) = (50, 16384);
    let s = statement(&wide, true, select("x", 50));
    assert_eq!(s.public().len(), 256);
    text.has("wide, b", hex(encode_field(s.digest())));

    let mut status = request_for(Q);
    let purposes = [Purpose::Revocation, Purpose::Suspension];
    status.checks.status = Some(StatusPolicy {
        accepted: vec![Snapshot::new(LIST, &purposes, &[0x80], 3).unwrap().digest()],
        allow_missing: false,
    });
    status.checks.holder_binding = Some(vec![]);
    text.has_statement("status", &statement(&status, true, None), 43);

    let mut scoped = request_for(Q);
    scoped.checks.pseudonym = Some(Pseudonym {
        label: "vote-2027-03".into(),
        uses: 2,
    });
    let mut s = statement(&scoped, true, None);
    let n = "2875bf3302ffb030102f68d689d48760bca7c436e866bbae807f6c83cce41081";
    s.pseudonym.as_mut().unwrap()[3] = field(n);
    text.has("pseudonym", n.into());
    text.has_statement("pseudonym", &s, 29);

    let mut signed = request_for(Q);
    let mut lists = vec![];
    for (purpose, inputs) in [(Purpose::Revocation, 114), (Purpose::Suspension, 41)] {
        let mut bits = vec![0; 1 << 14];
        bits[0] = 0x80;
        let snapshot = Snapshot::new(LIST, &[purpose], &bits, 1 << 17)
            .and_then(|list| list.sign(&issuer(1), &keypair_from_seed(&[1; 32]), 1, 91))
            .unwrap();
        lists.push(StatusList {
            issuer: 0,
            snapshot,
        });
        signed.checks.signed_status = Some(SignedStatus {
            max_age_seconds: 89,
            lists: lists.clone(),
        });
        let name = format!("{} signed lists", lists.len());
        text.has_statement(&name, &statement(&signed, true, None), inputs);
    }

    let tail = "SELECT ?r { { SELECT (COUNT(*) AS ?c) { { SELECT ?n { ?s <https://schema.org/name> ?n } ORDER BY CONCAT(?n, \"a\") } } } BIND(IF(true, COALESCE(?c, 5, 6), 7) AS ?r) }";
    text.has("tail, query", tail.into());
    let s = statement(&request_for(tail), true, select("r", 1));
    text.has_statement("tail", &s, 32);

    for (name, query, schema, condition, inputs) in [
        (
            "short-text",
            "ASK { ?s <https://schema.org/name> ?v FILTER(?v < 'm') }",
            columns::WIDE_SCHEMA,
            Condition::ShortText,
            29,
        ),
        (
            "no-blank-key",
            "SELECT ?s { ?s <urn:payments:account> ?v } ORDER BY ?s",
            columns::SCHEMA,
            Condition::NoBlankKey,
            43,
        ),
    ] {
        let mut r = request_for(query);
        (r.max_results, r.max_bytes) = (8, 16384);
        r.issuers[0].schema = schema;
        r.checks.conditions = vec![condition];
        text.has(&format!("{name}, query"), query.into());
        text.has_statement(name, &statement(&r, false, None), inputs);
    }
    assert!(text.wrong.is_empty(), "{}", text.wrong.join("\n"));
}

#[test]
fn the_vectors_of_the_post_quantum_method_are_current() {
    let mut text = Text {
        spec: PQ,
        wrong: vec![],
    };
    let m = "1c7e078daba633d32e7ae611d375f2638726581e0bd81b5efe4b0939579bdfdc";
    text.has("m", m.into());
    let mut leaves: Vec<Fr> = (100..103u64).map(Fr::from).collect();
    leaves.push(field(m));
    let a = Authority::new(1);
    let state = Registry::new(leaves).unwrap();
    let root = state.sign(&a.secret, &a.method, columns::SCHEMA, 1);

    let mut r = request_for(Q);
    r.issuers = vec![a.issuer(columns::SCHEMA, root)];
    r.max_bytes = 1 << 20;
    let mut s = statement(&r, true, None);
    s.pq_commitment = crate::pq::commit(field(m), 1u64.into());
    text.has("K", hex(encode_field(s.pq_commitment)));
    text.has_statement("base", &s, 88);
    let mut inputs = vec![];
    for input in s.public() {
        inputs.extend(encode_field(input).into_iter().rev());
    }
    text.has("inputs", hex(Sha256::digest(inputs)));

    let key = crate::pq::compiled(&r).unwrap();
    let circuit = key.circuit();
    let reduced = circuit.rewritten();
    let sizes = [
        circuit.constraints(),
        circuit.variables(),
        circuit.public_inputs(),
        reduced.constraints,
        reduced.variables,
    ];
    assert_eq!(sizes, [7077, 7152, 88, 3733, 3808]);
    text.has("circuit hash", hex(circuit.digest()));
    text.has("key digest", hex(key.digest()));
    let id = key.protocol_id();
    text.has(
        "protocol identifier",
        format!("{}` `{}", hex(&id[..32]), hex(&id[32..])),
    );
    assert!(text.wrong.is_empty(), "{}", text.wrong.join("\n"));
}
