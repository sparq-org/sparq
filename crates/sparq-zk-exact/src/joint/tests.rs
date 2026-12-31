use super::*;
use crate::{
    tests::bags::{payments, req},
    HolderCache, Setup,
};
use ark_ec::AffineRepr;
use std::sync::{Arc, LazyLock, Mutex};

const SUM: &str = "SELECT (SUM(?v) AS ?t) { GRAPH ?g { ?s :amount ?v } }";

fn approve(q: &str, slots: u8) -> (Request, Approved) {
    let mut r = req(q, slots);
    r.issuers = (1..=4).map(crate::tests::issuer).collect();
    approve_request(r)
}
fn approve_request(mut r: Request) -> (Request, Approved) {
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let key = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    (r, key)
}

/// Run one party per thread. Each result is that party's own.
fn run(
    session: &Session<'_>,
    digests: &[Digest],
    pieces: &[[Zeroizing<Vec<u8>>; 3]],
    links: [impl Link + Send; 3],
) -> [Result<(Evidence, Traffic)>; 3] {
    std::thread::scope(|s| {
        let threads: Vec<_> = links
            .into_iter()
            .enumerate()
            .map(|(id, mut link)| {
                let mine: Vec<_> = pieces.iter().map(|p| p[id].clone()).collect();
                s.spawn(move || session.compute(id, digests, &mine, &mut link))
            })
            .collect();
        let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        results.try_into().ok().unwrap()
    })
}

type Pieces = [Zeroizing<Vec<u8>>; 3];

fn digests(session: &Session<'_>, wallet: &[Imported]) -> Vec<Digest> {
    wallet.iter().map(|c| session.digest(c).unwrap()).collect()
}
fn split(session: &Session<'_>, wallet: &[Imported]) -> (Vec<Digest>, Vec<Pieces>) {
    let digests = digests(session, wallet);
    let pieces = wallet
        .iter()
        .enumerate()
        .map(|(i, c)| session.contribute(&digests, i, c).unwrap())
        .collect();
    (digests, pieces)
}

/// The joint evidence, after comparing it with that of one holder who has
/// all credentials.
fn agree((r, key): &(Request, Approved), wallet: &[Imported]) -> Evidence {
    let all = |_: &Request| Some((0..wallet.len()).collect());
    let single = key
        .prove_many(r, &r.domain, wallet, &Inputs::default(), all, |_, _| true)
        .unwrap();
    let session = key.joint(r, &r.domain).unwrap();
    let (digests, pieces) = split(&session, wallet);
    let results = run(&session, &digests, &pieces, Local::trio()).map(Result::unwrap);
    for (e, _) in &results {
        assert_eq!(e.proof, results[0].0.proof);
        assert_eq!(e.answer, single.answer);
        assert_eq!(e.select, single.select);
        // Each has its own blinder.
        assert_ne!(e.commitment, single.commitment);
        assert_eq!(e.proof.len(), single.proof.len());
        key.verifier.verify(r, e).unwrap();
        let mut other = r.clone();
        other.challenge[0] ^= 1;
        assert!(key.verifier.verify(&other, e).is_err());
        let mut wrong = e.clone();
        wrong.answer ^= true;
        assert!(key.verifier.verify(r, &wrong).is_err());
    }
    let [(e, _), ..] = results;
    e
}

fn cell(e: &Evidence) -> String {
    let rows = &e.select.as_ref().unwrap().rows;
    assert_eq!(rows.len(), 1, "{rows:?}");
    rows[0][0].as_ref().unwrap().to_string()
}

fn wallet(masks: &[u8]) -> Vec<Imported> {
    (1..)
        .zip(masks)
        .map(|(i, &mask)| Imported::import(&payments(i, mask)).unwrap())
        .collect()
}

static SUMS: LazyLock<(Request, Approved)> = LazyLock::new(|| approve(SUM, 3));

#[test]
fn a_sum_over_three_holders() {
    let first = agree(&SUMS, &wallet(&[1, 2, 4]));
    assert_eq!(cell(&first), decimal("3810.5"));
    // Two holders may leave the third slot empty.
    let second = agree(&SUMS, &wallet(&[3, 4]));
    assert_eq!(first.select, second.select);
    assert_ne!(first.proof, second.proof);
}

#[test]
fn a_threshold_on_the_total_of_four_holders() {
    let q = "ASK { { SELECT (SUM(?v) AS ?t) { GRAPH ?g { ?s :amount ?v } } } FILTER(?t > 5000) }";
    let key = approve(q, 4);
    assert!(agree(&key, &wallet(&[1, 2, 4, 2])).answer);
    assert!(!agree(&key, &wallet(&[1, 2, 4])).answer);
}

/// A credential of issuer `i` with these triples in the payments vocabulary.
fn statements(i: u8, triples: &str) -> Imported {
    use crate::tests::{issuer, licence};
    use sparq_merkle_suite::{columns, poseidon::keypair_from_seed};
    let mut doc = licence(i, &[], false).document;
    for line in triples.lines() {
        let [s, p, o] = line.trim().splitn(3, ' ').collect::<Vec<_>>()[..] else {
            continue;
        };
        doc += &format!("<urn:{s}> <urn:payments:{p}> {o} .\n");
    }
    let key = keypair_from_seed(&[i; 32]);
    let c = columns::issue(&doc, &issuer(i).method, &key, [i; 32]).unwrap();
    Imported::import(&c).unwrap()
}
fn decimal(v: &str) -> String {
    format!("\"{v}\"^^<http://www.w3.org/2001/XMLSchema#decimal>")
}

#[test]
fn a_join_across_holders() {
    // The first holder knows the categories, the others know the amounts.
    let groups = "s0 category <urn:payments:g0>
        s1 category <urn:payments:g0>
        s2 category <urn:payments:g1>";
    let amounts = [("s0", "1250.0"), ("s2", "1310.5"), ("s1", "20.25")]
        .map(|(s, v)| format!("{s} amount {}", decimal(v)));
    let wallet = [
        statements(1, groups),
        statements(2, &amounts[..2].join("\n")),
        statements(3, &amounts[2]),
    ];
    let key = approve(
        "SELECT (SUM(?v) AS ?t) { ?s :category :g0 . ?s :amount ?v }",
        3,
    );
    assert_eq!(cell(&agree(&key, &wallet)), decimal("1270.25"));
}

#[test]
fn a_count_of_subjects_that_two_holders_share() {
    let q = "SELECT (COUNT(DISTINCT ?s) AS ?n) { GRAPH ?g { ?s :amount ?v } }";
    let key = approve(q, 2);
    let e = agree(&key, &wallet(&[3, 6]));
    assert_eq!(
        cell(&e),
        r#""3"^^<http://www.w3.org/2001/XMLSchema#integer>"#
    );
}

/// Constants of the query reach the answer with their own spelling, which
/// neither kind nor value tells.
#[test]
fn a_constant_that_depends_on_several_holders() {
    for (term, expected) in [
        ("<urn:yes>", "<urn:yes>".to_string()),
        ("1.00", decimal("1.00")),
        (
            r#""a string of many bytes""#,
            r#""a string of many bytes""#.into(),
        ),
        (
            r#""2026-01-01"^^<http://www.w3.org/2001/XMLSchema#date>"#,
            r#""2026-01-01"^^<http://www.w3.org/2001/XMLSchema#date>"#.into(),
        ),
    ] {
        let q = format!("SELECT ?x {{ VALUES ?x {{ {term} }} FILTER EXISTS {{ ?s :amount ?v }} }}");
        assert_eq!(cell(&agree(&approve(&q, 2), &wallet(&[1, 2]))), expected);
    }
}

/// No credential decides whether the parties can read what they open.
#[test]
fn a_cell_that_may_hold_a_signed_term_is_refused() {
    let total = "{ SELECT (COUNT(?v) AS ?t) (MAX(?v) AS ?m) { ?s :amount ?v } }";
    for (q, single) in [
        (
            "SELECT (COUNT(?v) AS ?t) { ?s :amount ?v }".to_string(),
            true,
        ),
        (format!("SELECT ?t {total}"), true),
        // The verifier evaluates the second column.
        (format!("SELECT ?t (?t + 1 AS ?u) {total}"), false),
        (format!("SELECT (?t + ?m AS ?x) {total}"), true),
        (
            format!("SELECT (IF(?t > 1, <urn:a>, 2.00) AS ?x) {total}"),
            true,
        ),
        (
            format!("SELECT (COALESCE(?t, <urn:a>) AS ?x) {total}"),
            true,
        ),
        ("SELECT (MAX(?v) AS ?m) { ?s :amount ?v }".into(), false),
        ("SELECT (MIN(?v) AS ?m) { ?s :amount ?v }".into(), false),
        (format!("SELECT ?m {total}"), false),
        (format!("SELECT ?t ?m {total}"), false),
        (format!("SELECT (?m AS ?x) {total}"), false),
        (format!("SELECT (+?m AS ?x) {total}"), false),
        (
            format!("SELECT (IF(?t > 1, ?m, 2.00) AS ?x) {total}"),
            false,
        ),
        (format!("SELECT (COALESCE(?m, 2.00) AS ?x) {total}"), false),
        (format!("ASK {{ {total} FILTER(?m > 1) }}"), true),
        ("SELECT ?s { ?s :amount ?v } GROUP BY ?s".into(), false),
        (
            "SELECT (SAMPLE(?v) AS ?m) { ?s :amount ?v } GROUP BY ?v".into(),
            false,
        ),
        (
            "SELECT ?k { VALUES ?k { 1 } ?s :amount ?v } GROUP BY ?k".into(),
            true,
        ),
        (
            "SELECT ?x { { VALUES ?x { 1 } } UNION { ?s :amount ?x } }".into(),
            false,
        ),
        (
            "SELECT ?x { { VALUES ?x { 1 } } UNION { VALUES ?x { 2 } } }".into(),
            true,
        ),
        (
            "SELECT ?x { VALUES ?y { 1 } OPTIONAL { ?s :amount ?x } }".into(),
            false,
        ),
        ("SELECT ?g { GRAPH ?g { ?s :amount ?v } }".into(), false),
        ("SELECT ?g { GRAPH ?g { VALUES ?x { 1 } } }".into(), false),
        (format!("SELECT (DATATYPE(?m) AS ?x) {total}"), true),
        ("SELECT (STR(?v) AS ?x) { ?s :account ?v }".into(), false),
    ] {
        let source = format!("PREFIX : <urn:payments:> {q}");
        let schema = sparq_merkle_suite::columns::NUMERIC_SCHEMA;
        let program =
            crate::plan::Program::compile(&source, 2, 32, schema, &mut Default::default());
        let program = program.unwrap_or_else(|e| panic!("{e:?} {q}"));
        assert_eq!(program.single(), single, "{q}");
    }
}

#[test]
fn unsupported_requests_are_refused_before_any_contribution() {
    // The approval of another query is enough to reach the refusals here.
    let (r, key) = &*SUMS;
    assert_eq!(
        key.joint(r, "https://other.example").err(),
        Some(Error::Refused)
    );
    let mut other = r.clone();
    other.input_commitment = Some(
        encode(&ark_ed_on_bn254::EdwardsAffine::generator())
            .try_into()
            .unwrap(),
    );
    assert_eq!(
        key.joint(&other, &r.domain).err(),
        Some(Error::UnsupportedChecks)
    );
    // The parties make a Groth16 proof, so registry issuers do not fit.
    let docs = [1, 2].map(|i| (i, crate::tests::licence(i, &[], false).document));
    let (issuers, _) = crate::tests::registry::wallet(sparq_merkle_suite::columns::SCHEMA, &docs);
    let hashed = crate::tests::registry::pq_request(issuers, &r.query);
    assert_eq!(
        key.joint(&hashed, &hashed.domain).err(),
        Some(Error::UnsupportedChecks)
    );
    let mut bound = r.clone();
    bound.checks.holder_binding = Some(vec![]);
    let mut listed = r.clone();
    listed.checks.status = Some(crate::StatusPolicy {
        accepted: vec![[1; 32]],
        allow_missing: true,
    });
    let mut named = r.clone();
    named.min_credentials = 1;
    named.checks.pseudonym = Some(crate::Pseudonym {
        label: "vote".into(),
        uses: 1,
    });
    let mut linked = r.clone();
    linked.min_credentials = linked.max_credentials;
    linked.issuers.truncate(1);
    let signer = sparq_merkle_suite::columns::link::SigningKey::ed25519([7; 32]);
    linked.issuers[0].key = crate::IssuerKey::Linkable(signer.public_key());
    // Whether the data fits a condition is a fact about one holder.
    let mut fitting = req(
        "PREFIX : <urn:payments:> SELECT (SUM(?v) AS ?t) { ?s :p ?v }",
        2,
    );
    fitting.issuers.clone_from(&r.issuers);
    for issuer in &mut fitting.issuers {
        issuer.schema = sparq_merkle_suite::columns::NUMERIC_SCHEMA;
    }
    fitting.checks.conditions = vec![crate::Condition::TotalRange];
    let mut few = req(
        "ASK { { SELECT DISTINCT ?d { ?s <https://schema.org/birthDate> ?d } } FILTER(BOUND(?d)) }",
        4,
    );
    few.issuers.clone_from(&r.issuers);
    few.checks.conditions = vec![crate::Condition::FewRows];
    for other in [bound, listed, named, linked, fitting, few] {
        let (r, key) = approve_request(other);
        assert_eq!(
            key.joint(&r, &r.domain).err(),
            Some(Error::UnsupportedChecks)
        );
    }
    for (q, slots) in [
        // Which row is live.
        ("SELECT ?v { ?s :amount ?v }", 2),
        // The quotient is a choice of the prover.
        ("SELECT (AVG(?v) AS ?t) { GRAPH ?g { ?s :amount ?v } }", 2),
        (SUM, 1),
    ] {
        let (r, key) = approve(q, slots);
        assert_eq!(
            key.joint(&r, &r.domain).err(),
            Some(Error::UnsupportedQuery),
            "{q}"
        );
    }
}

#[test]
fn a_holder_cannot_contribute_a_credential_that_does_not_fit() {
    let (r, key) = &*SUMS;
    let session = key.joint(r, &r.domain).unwrap();
    let all = wallet(&[1, 2, 4]);
    let digests = digests(&session, &all);
    let err = |d: &[Digest], i, c| session.contribute(d, i, c).err();
    assert_eq!(err(&digests, 1, &all[0]), Some(Error::Commitment));
    assert_eq!(err(&digests, 3, &all[0]), Some(Error::Commitment));
    let twice = [digests[0], digests[0]];
    assert_eq!(err(&twice, 0, &all[0]), Some(Error::Credential));
    assert_eq!(err(&[], 0, &all[0]), Some(Error::Capacity));
    assert_eq!(err(&[[255; 32]], 0, &all[0]), Some(Error::Encoding));
    // Signed by a key that the request does not accept.
    let stranger = Imported::import(&payments(9, 1)).unwrap();
    assert_eq!(session.digest(&stranger).err(), Some(Error::Issuer));
    let digest = sparq_merkle_suite::poseidon::field_bytes(stranger.message());
    assert_eq!(err(&[digest], 0, &stranger), Some(Error::Issuer));
    // Rows changed after signing.
    let mut changed = all[0].clone();
    changed.alter(|t| {
        for page in &mut t.pages {
            if let Some(cell) = page.iter_mut().flatten().find(|c| **c != Fr::ZERO) {
                *cell += Fr::ONE;
            }
        }
    });
    assert_eq!(err(&digests, 0, &changed), Some(Error::Credential));
}

/// A link that keeps a copy of what it sends and may change one message.
struct Tap {
    inner: Local,
    sent: Log,
    change: Option<usize>,
}
type Log = Arc<Mutex<Vec<Vec<u8>>>>;
impl Tap {
    fn trio(change: Option<(usize, usize)>) -> ([Self; 3], [Log; 3]) {
        let logs: [Log; 3] = Default::default();
        let mut id = 0;
        let taps = Local::trio().map(|inner| {
            id += 1;
            Self {
                inner,
                sent: logs[id - 1].clone(),
                change: change.filter(|c| c.0 == id - 1).map(|c| c.1),
            }
        });
        (taps, logs)
    }
}
impl Link for Tap {
    fn send(&mut self, to: usize, mut message: Vec<u8>) -> Result<()> {
        let mut sent = self.sent.lock().unwrap();
        sent.push(message.clone());
        if self.change == Some(sent.len() - 1) {
            message[0] ^= 1;
        }
        self.inner.send(to, message)
    }
    fn receive(&mut self, from: usize) -> Result<Vec<u8>> {
        self.inner.receive(from)
    }
}
/// Run a step of the protocol on its own, and return what each party sent.
fn step(f: impl Fn(&mut Party<'_>) + Sync) -> [Log; 3] {
    let (taps, logs) = Tap::trio(None);
    std::thread::scope(|s| {
        for (id, mut link) in taps.into_iter().enumerate() {
            let f = &f;
            s.spawn(move || {
                f(&mut Party::join(id, &mut link, &[7; 32], [[0; 32]; 2])
                    .unwrap()
                    .0)
            });
        }
    });
    logs
}
fn sizes(log: &Log) -> Vec<usize> {
    log.lock().unwrap().iter().map(Vec::len).collect()
}

#[test]
fn a_wrong_contribution_stops_before_anything_is_open() {
    let (r, key) = &*SUMS;
    let session = key.joint(r, &r.domain).unwrap();
    let (digests, pieces) = split(&session, &wallet(&[1, 2, 4]));
    let (taps, good) = Tap::trio(None);
    for r in run(&session, &digests, &pieces, taps) {
        r.unwrap();
    }
    let good = good.each_ref().map(sizes);
    let wires = session.contributed(1).count();
    // Both copies change, or the parties would stop at once.
    for at in [0, 1, wires / 3, wires / 2, wires - 1] {
        let mut bad = pieces.clone();
        // Component 2 follows the tag and the seed for party 1, and the tag
        // for party 2. Add one to the same wire in both copies.
        for (party, start) in [(1, 64), (2, 32)] {
            let bytes = &mut bad[1][party][start + 32 * at..][..32];
            let v: Fr = decode(bytes).unwrap();
            bytes.copy_from_slice(&encode(&(v + Fr::ONE)));
        }
        let (taps, sent) = Tap::trio(None);
        for r in run(&session, &digests, &bad, taps) {
            assert_eq!(r.err(), Some(Error::Proof), "{at}");
        }
        for (bad, good) in sent.iter().map(sizes).zip(&good) {
            // The check of the first constraints was the last exchange. The
            // answer, its value, the second check and the proof follow it.
            let rest = &good[bad.len()..];
            assert!(good.starts_with(&bad));
            assert_eq!(rest[..2], [32, 96], "answer, then its cell");
        }
    }
    // Pieces for another party, slot, order or request.
    let mut swapped = pieces.clone();
    swapped[0].swap(0, 1);
    let order = [digests[1], digests[0], digests[2]];
    let mut later = r.clone();
    later.challenge[0] ^= 1;
    let other = key.joint(&later, &r.domain).unwrap();
    for results in [
        run(&session, &digests, &swapped, Local::trio()),
        run(&session, &order, &pieces, Local::trio()),
        run(&other, &digests, &pieces, Local::trio()),
        run(&session, &digests, &pieces[..2], Local::trio()),
    ] {
        assert!(results.iter().all(Result::is_err));
    }
}

/// The coefficients are known to all parties, so without the random factor a
/// failed check would open a function of the wires.
#[test]
fn a_failed_check_opens_a_random_value() {
    let (_, key) = &*SUMS;
    let opened = || {
        let logs = step(|party| {
            // Only the constant wire is set, which breaks some constraints.
            let mut z = vec![Share::default(); key.template.variables];
            z[0] = party.public(Fr::ONE);
            let mut coefficients = Stream::new(&[1; 32], b"rows");
            let result = Rows::new(key).check(party, &z, &mut coefficients, |_| true);
            assert_eq!(result, Err(Error::Proof));
        });
        // The masks of the three last messages cancel.
        let last = |log: &Log| decode::<Fr>(log.lock().unwrap().last().unwrap()).unwrap();
        logs.iter().map(last).sum::<Fr>()
    };
    let (first, second) = (opened(), opened());
    assert!(first != Fr::ZERO && second != Fr::ZERO);
    assert_ne!(first, second);
}

/// Two proofs from the same wires share no element.
#[test]
fn each_proof_has_new_blinders() {
    let (r, key) = &*SUMS;
    let session = key.joint(r, &r.domain).unwrap();
    let proof = || {
        let out = Mutex::new(None);
        step(|party| {
            let z = vec![party.public(Fr::ONE); key.template.variables];
            let proof = session.prove(party, &z, Rows::new(key)).unwrap();
            *out.lock().unwrap() = Some(proof);
        });
        out.into_inner().unwrap().unwrap()
    };
    let (first, second) = (proof(), proof());
    assert_ne!(first.a, second.a);
    assert_ne!(first.b, second.b);
    assert_ne!(first.c, second.c);
}

/// The steps before the first check hide values only if both holders of each
/// component have the same one.
#[test]
fn parties_with_different_copies_stop_before_they_compute() {
    let (r, key) = &*SUMS;
    let session = key.joint(r, &r.domain).unwrap();
    let all = wallet(&[1, 2, 4]);
    let (digests, pieces) = split(&session, &all);
    let last = 32 * (session.contributed(1).count() - 1);
    let mut cases = vec![];
    // One wire of component 2, then a seed, each at one party only. Party
    // `i` has the components `i` and `i + 1` after the tag.
    for (party, at, other) in [
        (1, 64, 2),
        (1, 64 + last, 2),
        (2, 32, 1),
        (2, 32 + last, 1),
        (0, 32, 2),
        (2, 64 + last, 0),
        (0, 64, 1),
        (1, 32, 0),
    ] {
        let mut bad = pieces.clone();
        bad[1][party][at] ^= 1;
        cases.push((bad, vec![party, other]));
    }
    // A holder that split its credential again for one party.
    let again = session.contribute(&digests, 1, &all[1]).unwrap();
    for party in 0..3 {
        let mut bad = pieces.clone();
        bad[1][party] = again[party].clone();
        cases.push((bad, vec![0, 1, 2]));
    }
    for (i, (bad, stopped)) in cases.into_iter().enumerate() {
        let (taps, sent) = Tap::trio(None);
        for result in run(&session, &digests, &bad, taps) {
            assert_eq!(result.err(), Some(Error::Peer), "{i}");
        }
        for id in stopped {
            // Joining takes two messages. The other may have hung up before.
            assert!([96, 128].starts_with(&sizes(&sent[id])), "{i} {id}");
        }
    }
}

#[test]
fn one_credential_does_not_count_twice() {
    // The same graph under two salts gives two digests.
    let (r, key) = &*SUMS;
    let session = key.joint(r, &r.domain).unwrap();
    let c = &wallet(&[1])[0];
    let key = sparq_merkle_suite::poseidon::keypair_from_seed(&[1; 32]);
    let again = c.forge(&key, [77; 32], |_| {});
    let (digests, pieces) = split(&session, &[c.clone(), again]);
    assert_ne!(digests[0], digests[1]);
    for r in run(&session, &digests, &pieces, Local::trio()) {
        assert_eq!(r.err(), Some(Error::Proof));
    }
}

/// The verifier's request goes to every holder and party as bytes. One
/// presentation comes back, and the ordinary service code checks it.
#[test]
fn the_verifier_reads_an_ordinary_presentation() {
    use crate::service::{AcceptOnce, StoredRequest};
    struct Once(std::cell::Cell<bool>);
    impl AcceptOnce for Once {
        fn accept_once(&self, _: Digest, _: u64, _: u64) -> Result<()> {
            match self.0.replace(true) {
                false => Ok(()),
                true => Err(Error::Replay),
            }
        }
    }
    let (r, key) = &*SUMS;
    let stored = StoredRequest::create(r.clone(), &key.verifier, [8; 32]).unwrap();
    let read = || StoredRequest::read(stored.bytes(), r.issuers.clone(), key).unwrap();
    let wallet = wallet(&[1, 2, 4]);
    let digests = digests(&key.joint(r, &r.domain).unwrap(), &wallet);
    let pieces: Vec<_> = (0..3)
        .map(|i| {
            let own = read();
            let session = key.joint(own.request(), &r.domain).unwrap();
            session.contribute(&digests, i, &wallet[i]).unwrap()
        })
        .collect();
    let own = read();
    let session = key.joint(own.request(), &r.domain).unwrap();
    let results = run(&session, &digests, &pieces, Local::trio()).map(Result::unwrap);
    let bytes = results.map(|(e, _)| own.present_joint(&e).unwrap());
    assert!(bytes.iter().all(|b| *b == bytes[0]));
    let once = Once(false.into());
    let check = |b: &[u8]| stored.verify(&key.verifier, b, &r.domain, &once);
    let text = String::from_utf8(bytes[0].clone()).unwrap();
    let changed = text.replacen("3810.5", "3811.5", 1);
    assert_ne!(text, changed);
    assert!(check(changed.as_bytes()).is_err());
    let accepted = check(&bytes[0]).unwrap();
    let rows = accepted.select.unwrap().rows;
    assert!(rows[0][0].as_ref().unwrap().to_string().contains("3810.5"));
    assert_eq!(check(&bytes[0]).err(), Some(Error::Replay));
    // Pieces made for one request are of no use for another.
    let mut r = r.clone();
    r.challenge[0] ^= 1;
    let other = key.joint(&r, &r.domain).unwrap();
    for result in run(&other, &digests, &pieces, Local::trio()) {
        assert!(result.is_err());
    }
}

#[test]
fn a_party_that_sends_wrong_messages_gets_no_false_evidence() {
    let (r, key) = &*SUMS;
    let session = key.joint(r, &r.domain).unwrap();
    let all = wallet(&[1, 2, 4]);
    let (digests, pieces) = split(&session, &all);
    let (taps, good) = Tap::trio(None);
    let [(honest, _), ..] = run(&session, &digests, &pieces, taps).map(Result::unwrap);
    // A message of field elements decodes as such in every run, but hardly
    // ever do all of a message's random bits.
    let fields =
        |m: &Vec<u8>| m.len().is_multiple_of(32) && from_bytes::<Fr>(m, m.len() / 32).is_ok();
    let mut field = good
        .each_ref()
        .map(|log| log.lock().unwrap().iter().map(fields).collect::<Vec<_>>());
    let mut harmless = vec![];
    for id in 0..3 {
        for at in (4 * id..field[id].len()).step_by(12) {
            let (taps, sent) = Tap::trio(Some((id, at)));
            let results = run(&session, &digests, &pieces, taps);
            if results.iter().all(Result::is_ok) {
                harmless.push((id, at));
            }
            for (e, _) in results.into_iter().flatten() {
                key.verifier.verify(r, &e).unwrap();
                assert_eq!(e.select, honest.select);
            }
            for (field, log) in field.iter_mut().zip(&sent) {
                for (field, m) in field.iter_mut().zip(log.lock().unwrap().iter()) {
                    *field &= fields(m);
                }
            }
        }
    }
    // A changed bit can vanish in the next conjunction of a zero test. Any
    // other change stops a party. The last four messages are curve points.
    for (id, at) in harmless {
        let field = &field[id];
        assert!(!field[at] && at + 4 < field.len(), "{id} {at}");
    }
}

#[test]
fn larger_table_framed_contributions() {
    use crate::tests::{issuer, licence};
    use sparq_merkle_suite::{columns, poseidon::keypair_from_seed};
    use std::fmt::Write;
    use std::io::Read;

    let mut r = req(
        "SELECT (COUNT(*) AS ?n) { GRAPH ?g { ?s :category ?v } }",
        2,
    );
    r.issuers = (1..=2).map(issuer).collect();
    for key in &mut r.issuers {
        key.schema = columns::WIDE_SCHEMA;
    }
    let make = |i: u8, n: usize, entries: usize| {
        let mut doc = licence(i, &[], false).document;
        // Repeated triples across different credential graphs count separately.
        for j in 0..entries {
            writeln!(doc, "<urn:s{j}> <urn:payments:category> <urn:value> .").unwrap();
        }
        for j in doc.lines().count()..n {
            writeln!(doc, "<urn:s{j}> <urn:other> <urn:value> .").unwrap();
        }
        let c = columns::issue_for(
            columns::WIDE_SCHEMA,
            &doc,
            &issuer(i).method,
            &keypair_from_seed(&[i; 32]),
            [i; 32],
            Default::default(),
        )
        .unwrap();
        assert_eq!(columns::open(&c).unwrap().count, n);
        Imported::import(&c).unwrap()
    };
    let wallet = [make(1, columns::WIDE_CAPACITY, 16), make(2, 80, 11)];
    let (r, key) = approve_request(r);
    let session = key.joint(&r, &r.domain).unwrap();
    let (digests, pieces) = split(&session, &wallet);
    std::thread::scope(|scope| {
        let workers: Vec<_> = Local::trio()
            .into_iter()
            .enumerate()
            .map(|(id, mut link)| {
                let mut frames: Vec<_> = pieces
                    .iter()
                    .enumerate()
                    .map(|(slot, p)| {
                        assert_eq!(session.piece_bytes(id, slot).unwrap(), p[id].len());
                        let (first, rest) = p[id].split_at(37);
                        first.chain(rest)
                    })
                    .collect();
                let (session, digests) = (&session, &digests);
                scope.spawn(move || {
                    session
                        .compute_from_readers(id, digests, &mut frames, &mut link)
                        .unwrap()
                        .0
                })
            })
            .collect();
        for worker in workers {
            let e = worker.join().unwrap();
            key.verifier.verify(&r, &e).unwrap();
            assert_eq!(
                cell(&e),
                r#""27"^^<http://www.w3.org/2001/XMLSchema#integer>"#
            );
        }
    });
}
