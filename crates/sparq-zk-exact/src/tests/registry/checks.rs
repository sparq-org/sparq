//! Data conditions, signed status lists and pseudonyms of registry issuers.
use super::*;
use crate::{
    pseudonym::Opening,
    r1cs::{each_witness_is_bound, Wire},
    service::{AcceptOnce, Acceptance, StoredRequest},
    tests::checks::{status, URL},
    Condition::{self, FewRows, ShortIri, ShortText, TotalRange},
    ConditionSet, Pseudonym, SignedSnapshot, SignedStatus, Snapshot, StatusList,
};
use ark_ff::{BigInteger as _, PrimeField as _};
use ark_r1cs_std::prelude::*;
use ark_relations::gr1cs::ConstraintSystem;
use columns::Purpose::{self, Revocation, Suspension};
use registry::HolderSecret;
use sparq_merkle_suite::poseidon::field_bytes;
use std::sync::Mutex;

const ACCEPTED: [u8; 32] = [3; 32];

/// Keeps every challenge and pseudonym.
#[derive(Default)]
struct Seen(Mutex<Vec<Digest>>);
impl Seen {
    fn take(&self, new: &[Digest]) -> Result<()> {
        let mut seen = self.0.lock().unwrap();
        if new.iter().any(|value| seen.contains(value)) {
            return Err(Error::Replay);
        }
        seen.extend(new);
        Ok(())
    }
}
impl AcceptOnce for Seen {
    fn accept_once(&self, challenge: Digest, _: u64, _: u64) -> Result<()> {
        self.take(&[challenge])
    }
    fn accept_once_with_pseudonym(&self, c: Digest, _: u64, _: u64, n: Digest) -> Result<()> {
        self.take(&[c, n])
    }
}

/// A stored request, and the holder's reading of its bytes.
struct Exchange {
    stored: StoredRequest,
    local: StoredRequest,
}
impl Exchange {
    fn new(r: Request) -> Self {
        let stored = StoredRequest::create_pq(r, ACCEPTED).unwrap();
        let issuers = stored.request().issuers.clone();
        let local = StoredRequest::read_pq(stored.bytes(), issuers).unwrap();
        assert_eq!(local.request(), stored.request());
        Self { stored, local }
    }
    fn request(&self) -> &Request {
        self.stored.request()
    }
    /// Present the whole wallet.
    fn present(&self, wallet: &[Imported], inputs: &Inputs<'_>) -> Result<Vec<u8>> {
        let all = Some((0..wallet.len()).collect());
        let domain = &self.request().domain;
        self.local
            .present_pq(domain, wallet, inputs, Clock::new(5).slot(), |_| all)
    }
    fn accept(&self, bytes: &[u8], store: &Seen) -> Result<Acceptance> {
        self.stored.verify_pq(bytes, &self.request().domain, store)
    }
    /// Present, verify, and refuse the replay.
    fn run(&self, wallet: &[Imported], inputs: &Inputs<'_>, store: &Seen) -> Acceptance {
        let bytes = self.present(wallet, inputs).unwrap();
        let accepted = self.accept(&bytes, store).unwrap();
        assert_eq!(accepted.session, ACCEPTED);
        assert_eq!(self.accept(&bytes, store).err(), Some(Error::Replay));
        accepted
    }
}

/// Local evidence over the whole wallet.
fn evidence(r: &Request, wallet: &[Imported], inputs: &Inputs<'_>) -> Result<Evidence> {
    let all = Some((0..wallet.len()).collect());
    crate::pq::prove(r, &r.domain, wallet, inputs, |_| all, |_, _| true)
}

fn select(r: &Request, wallet: &[&Imported], inputs: &Inputs<'_>) -> Result<Relation> {
    Relation::select(r, &r.admit(r.verification_key)?, wallet, inputs)
}

/// Whether a prover could complete the relation of this witness.
fn holds(r: Relation) -> bool {
    let t = cached_template(&r.statement.shape);
    let z = r.assign_with(t.variables, false);
    z.is_ok_and(|z| t.check(&z).is_ok())
}

/// The proof of `e` holds for exactly the statement's public words.
fn each_public_word_is_bound(
    r: &Request,
    e: &Evidence,
    words: impl Fn(&crate::statement::Statement) -> Vec<Fr>,
) {
    let plan = r.admit(r.verification_key).unwrap();
    let release = match &plan.program {
        Some(p) => p.checked(e.select.clone(), e.graph.clone()).unwrap(),
        None => Default::default(),
    };
    let commitment = crate::pq::decode_field(&e.commitment).unwrap();
    let mut s = crate::statement::Statement::new(r, &plan, e.answer, Default::default(), release);
    s.pq_commitment = commitment;
    s.disclose(e.pseudonym.as_ref()).unwrap();
    let (_, t) = pq_template(&s.shape).unwrap();
    let [a, b, c] = t.matrices.as_slice() else {
        unreachable!()
    };
    let circuit = sparq_whir::Circuit::from_rows(a, b, c, t.variables, t.inputs - 1).unwrap();
    let params = sparq_whir::Params::for_circuit(&circuit);
    let key = sparq_whir::Key::new(std::sync::Arc::new(circuit), params).unwrap();
    let public = s.public();
    let check = |public: &[Fr]| key.verify(public, crate::pq::METHOD.as_bytes(), &e.proof);
    check(&public).unwrap();
    let words = words(&s);
    let at = public.windows(words.len()).position(|w| w == words);
    let at = at.expect("consecutive words");
    for i in at..at + words.len() {
        let mut changed = public.clone();
        changed[i] += Fr::from(1);
        assert!(check(&changed).is_err(), "{i}");
    }
}

mod conditions {
    use super::*;

    const X: &str = "http://www.w3.org/2001/XMLSchema#integer";

    fn fact(s: &str, p: &str, v: &str) -> String {
        format!("<urn:{s}> <urn:payments:{p}> \"{v}\"^^<{X}> .\n")
    }

    fn needs(list: &[Condition]) -> Option<Error> {
        Some(Error::NeededConditions(ConditionSet::new(list)))
    }

    fn numeric(facts: &[String], query: &str) -> (Request, Vec<Imported>) {
        let docs: Vec<_> = facts
            .iter()
            .zip(1..)
            .map(|(facts, i)| (i, age(i, &[]) + facts))
            .collect();
        let (issuers, wallet) = wallet(columns::NUMERIC_SCHEMA, &docs);
        let mut r = pq_request(issuers, &format!("PREFIX : <urn:payments:> {query}"));
        r.max_credentials = facts.len() as u8;
        r.max_results = 24;
        (r, wallet)
    }

    // Both parties name exactly the list of the plan, the wallet opts in, and
    // a value outside the condition stays with the holder.
    fn exchanged(
        good: &[String],
        outside: &[String],
        query: &str,
        condition: Condition,
        expected: Option<&str>,
    ) {
        let (mut r, wallet) = numeric(good, query);
        assert_eq!(
            StoredRequest::create_pq(r.clone(), ACCEPTED).err(),
            needs(&[condition])
        );
        assert_eq!(r.admit(r.verification_key).err(), needs(&[condition]));
        r.checks.conditions = vec![condition];
        let x = Exchange::new(r);
        let r = x.request();
        let inputs = Inputs {
            allow_conditions: true,
            ..chosen()
        };
        assert_eq!(evidence(r, &wallet, &chosen()).err(), Some(Error::Refused));
        assert_eq!(x.present(&wallet, &chosen()).err(), Some(Error::Refused));
        let e = evidence(r, &wallet, &inputs).unwrap();
        assert_eq!(e.conditions, [condition]);
        crate::pq::verify(r, &e).unwrap();
        // A missing, another, an additional and a repeated condition.
        for list in [
            vec![],
            vec![ShortText],
            vec![condition, ShortText],
            vec![condition; 2],
        ] {
            let mut other = r.clone();
            other.checks.conditions.clone_from(&list);
            assert_eq!(
                crate::pq::verify(&other, &e),
                Err(needs(&[condition]).unwrap())
            );
            assert_eq!(
                StoredRequest::create_pq(other.clone(), ACCEPTED).err(),
                needs(&[condition])
            );
            let selected = |_: &Request| panic!("selected");
            let refused =
                crate::pq::prove(&other, &r.domain, &wallet, &inputs, selected, |_, _| true);
            assert_eq!(refused.err(), needs(&[condition]));
            let mut other = e.clone();
            other.conditions = list;
            assert_eq!(
                crate::pq::verify(r, &other),
                Err(needs(&[condition]).unwrap())
            );
        }
        let accepted = x.run(&wallet, &inputs, &Seen::default());
        assert_eq!(accepted.conditions, [condition]);
        assert!(accepted.answer);
        let first = accepted
            .select
            .as_ref()
            .map(|s| s.rows[0][0].clone().unwrap());
        assert_eq!(first.map(|t| t.to_string()).as_deref(), expected);

        let (other, wallet) = numeric(outside, query);
        assert_eq!(other.max_credentials, r.max_credentials);
        let mut other = Request {
            checks: r.checks.clone(),
            ..other
        };
        other = keyed(other);
        assert_eq!(
            evidence(&other, &wallet, &inputs).err(),
            Some(Error::OutsideConditions(condition))
        );
        assert_eq!(
            Exchange::new(other).present(&wallet, &inputs).err(),
            Some(Error::Refused)
        );
    }

    #[test]
    fn one_credential_bounds_an_exact_total() {
        exchanged(
            &[fact("a", "p", "1") + &fact("b", "p", "2")],
            &[fact("a", "p", "9223372036854775807") + &fact("b", "p", "1")],
            "ASK { { SELECT (AVG(?x) AS ?t) { ?s :p ?x } } FILTER(BOUND(?t)) }",
            TotalRange,
            None,
        );
    }

    fn births(i: u8, count: u8) -> String {
        let born = |k| format!("<urn:c{i}:{k}> <https://schema.org/birthDate> {DAY} .\n");
        (0..count).map(born).collect()
    }
    const DAY: &str = "\"2009-05-23\"^^<http://www.w3.org/2001/XMLSchema#date>";

    // Only a selection of an admitted size reaches the check of its values.
    #[test]
    fn a_holder_shows_as_many_credentials_as_the_request_admits() {
        let facts = ["a", "b", "c", "d"].map(|s| fact(s, "p", "9223372036854775807"));
        let query = "ASK { { SELECT (SUM(?x) AS ?t) { ?s :p ?x } } FILTER(BOUND(?t)) }";
        let (mut r, wallet) = numeric(&facts, query);
        (r.min_credentials, r.max_credentials) = (2, 3);
        r.checks.conditions = vec![TotalRange];
        let r = keyed(r);
        let inputs = Inputs {
            allow_conditions: true,
            ..chosen()
        };
        let shown = |indices: &[usize]| {
            let some = Some(indices.to_vec());
            crate::pq::prove(&r, &r.domain, &wallet, &inputs, |_| some, |_, _| true).err()
        };
        for refused in [&[][..], &[0], &[0, 1, 2, 3], &[0, 4]] {
            assert_eq!(shown(refused), Some(Error::Refused), "{refused:?}");
        }
        for admitted in [&[0, 1][..], &[3, 1], &[0, 1, 2]] {
            assert_eq!(shown(admitted), Some(Error::OutsideConditions(TotalRange)));
        }
    }

    #[test]
    fn one_credential_joins_its_few_dates() {
        exchanged(
            &[births(1, 8)],
            &[births(1, 9)],
            "SELECT DISTINCT ?d { ?a <https://schema.org/birthDate> ?d . \
             ?b <https://schema.org/birthDate> ?d FILTER(?a != ?b) }",
            FewRows,
            Some(DAY),
        );
    }

    #[test]
    fn two_credentials_release_their_few_dates() {
        for (first, second) in [(9, 1), (0, 9)] {
            exchanged(
                &[births(1, 8), births(2, 3)],
                &[births(1, first), births(2, second)],
                "SELECT ?d { ?s <https://schema.org/birthDate> ?d }",
                FewRows,
                Some(DAY),
            );
        }
    }

    // A Groth16 setup for four whole tables of this size is too large.
    #[test]
    fn four_credentials_release_their_few_dates() {
        let good = [births(1, 8), births(2, 0), births(3, 1), births(4, 8)];
        let mut outside = good.clone();
        outside[3] = births(4, 9);
        let query = "SELECT ?d { ?s <https://schema.org/birthDate> ?d }";
        exchanged(&good, &outside, query, FewRows, Some(DAY));
        let classic = crate::Plan::with_schema(query, 4, 24, columns::NUMERIC_SCHEMA);
        assert_eq!(classic.err(), Some(Error::Capacity));
    }

    // The signed subject keys of two issuers never order their rows together,
    // so the order needs short subjects.
    #[test]
    fn two_credentials_order_short_subjects() {
        let long = "x".repeat(36);
        assert_eq!(format!("urn:{long}").len(), 40);
        for swap in [false, true] {
            let mut good = [fact("b", "amount", "1"), fact("a", "amount", "2")];
            let mut outside = [fact("b", "amount", "1"), fact(&long, "amount", "2")];
            if swap {
                good.reverse();
                outside.reverse();
            }
            exchanged(
                &good,
                &outside,
                "SELECT ?s { ?s :amount ?x } ORDER BY ?s LIMIT 1",
                ShortIri,
                Some("<urn:a>"),
            );
        }
    }
}

mod signed {
    use super::*;

    const OTHER: &str = "https://list.example/other";
    const BITS: u32 = Snapshot::MIN_SIGNED_BITS as u32;
    /// Entries below one subtree root of a summary.
    const BLOCK: u32 = 19_683;

    fn tree(url: &str, purpose: Purpose, set: &[u32]) -> Snapshot {
        let mut bytes = vec![0; BITS as usize / 8];
        for &i in set {
            bytes[i as usize / 8] |= 0x80 >> (i % 8);
        }
        Snapshot::new(url, &[purpose], &bytes, BITS.into()).unwrap()
    }

    fn sign(tree: &Snapshot, issuer: &Issuer, i: u8, expires: u64) -> SignedSnapshot {
        let cert = tree
            .sign_registry(issuer, &Authority::new(i).secret, 1, expires)
            .unwrap();
        let read = SignedSnapshot::read(issuer, &cert.encode()).unwrap();
        assert_eq!(read, cert);
        assert!(read.matches(tree));
        read
    }

    fn policy(certs: &[(usize, &SignedSnapshot)]) -> SignedStatus {
        let list = |&(issuer, s): &(usize, &SignedSnapshot)| StatusList {
            issuer,
            snapshot: s.clone(),
        };
        SignedStatus {
            max_age_seconds: 89,
            lists: certs.iter().map(list).collect(),
        }
    }

    fn entry(url: &str, name: &str, purpose: &str, index: u32) -> String {
        status(index, name, purpose).replace(URL, url)
    }

    fn holding(issuers: &[Issuer], certs: &[(usize, &SignedSnapshot)]) -> Request {
        let mut r = pq_request(issuers.to_vec(), QUERY);
        r.max_credentials = issuers.len() as u8;
        r.checks.signed_status = Some(policy(certs));
        r
    }

    #[test]
    fn summaries_name_the_issuer_and_not_its_root() {
        let (issuers, _) = wallet(
            columns::SCHEMA,
            &[(1, age(1, &["2009-05-23"])), (2, age(2, &["2009-05-23"]))],
        );
        let list = tree(URL, Revocation, &[1]);
        let cert = sign(&list, &issuers[0], 1, 91);
        // The next epoch of the issuer keeps the summary.
        let a = Authority::new(1);
        let next = Registry::new(vec![Fr::from(5)]).unwrap();
        let next = a.issuer(
            columns::SCHEMA,
            next.sign(&a.secret, &a.method, columns::SCHEMA, 2),
        );
        assert_ne!(next, issuers[0]);
        assert_eq!(SignedSnapshot::read(&next, &cert.encode()).unwrap(), cert);
        let fields = |r: &Request| r.check_fields(r.verification_key);
        let mut r = holding(&issuers[..1], &[(0, &cert)]);
        fields(&r).unwrap();
        r.issuers[0] = next;
        fields(&r).unwrap();
        // Any other issuer, method, format or key.
        let IssuerKey::Registry { root, .. } = &issuers[0].key else {
            unreachable!()
        };
        let foreign = IssuerKey::Registry {
            key: Authority::new(2).secret.public_key(),
            root: root.clone(),
        };
        let changes: [&dyn Fn(&mut Issuer); 5] = [
            &|k| k.iri.push('x'),
            &|k| k.method.push('x'),
            &|k| k.schema = columns::WIDE_SCHEMA,
            &|k| k.key = foreign.clone(),
            &|k| k.key = issuer(1).key,
        ];
        for (i, change) in changes.iter().enumerate() {
            let mut wrong = issuers[0].clone();
            change(&mut wrong);
            assert!(SignedSnapshot::read(&wrong, &cert.encode()).is_err(), "{i}");
            let mut r = holding(&issuers[..1], &[(0, &cert)]);
            r.issuers[0] = wrong;
            assert!(r.checks.signed_status.as_ref().unwrap().check(&r) == Err(Error::Issuer));
        }
        // Each kind of key signs for its own kind of issuer.
        let own = &Authority::new(1).secret;
        let classic = keypair_from_seed(&[1; 32]);
        assert!(list.sign(&issuers[0], &classic, 1, 91).is_err());
        assert!(list.sign_registry(&issuer(1), own, 1, 91).is_err());
        assert!(list.sign_registry(&issuers[1], own, 1, 91).is_err());
        assert!(list.sign_registry(&issuers[0], own, 1, 1).is_err());
        // Every field is signed and has one spelling.
        let text: serde_json::Value = serde_json::from_slice(&cert.encode()).unwrap();
        let signature = text["signature"].as_str().unwrap();
        assert!(signature.starts_with('u'));
        let twin = sign(&tree(URL, Revocation, &[2]), &issuers[0], 1, 91);
        assert!(cert.conflicts(&twin));
        let twin: serde_json::Value = serde_json::from_slice(&twin.encode()).unwrap();
        for (k, value) in [
            ("url", OTHER.into()),
            ("purpose", "suspension".into()),
            ("bits", (BITS + 1).into()),
            ("asOf", 0.into()),
            ("expires", 92.into()),
            ("roots", twin["roots"].clone()),
            ("signature", twin["signature"].clone()),
            ("signature", signature[1..].into()),
            ("signature", format!("{signature}=").into()),
            ("signature", signature[..signature.len() - 4].into()),
            ("extra", true.into()),
        ] {
            let mut v = text.clone();
            v[k] = value;
            let bytes = crate::compact_json(&v).into_bytes();
            assert!(SignedSnapshot::read(&issuers[0], &bytes).is_err(), "{k}");
        }
    }

    // A summary may be as long as a request of its own method.
    #[test]
    fn long_summaries_follow_the_method() {
        let url = format!("https://list.example/{}", "x".repeat(1 << 16));
        let list = tree(&url, Revocation, &[]);
        let (issuers, _) = wallet(columns::SCHEMA, &[(1, age(1, &[]))]);
        sign(&list, &issuers[0], 1, 91);
        let cert = list
            .sign(&issuer(1), &keypair_from_seed(&[1; 32]), 1, 91)
            .unwrap();
        assert_eq!(
            SignedSnapshot::read(&issuer(1), &cert.encode()).err(),
            Some(Error::Capacity)
        );
    }

    #[test]
    fn one_credential_is_not_revoked() {
        let doc = age(1, &["2009-05-23"]) + &entry(URL, "a", "revocation", BLOCK + 2);
        let (issuers, wallet) = wallet(columns::SCHEMA, &[(1, doc)]);
        let list = tree(URL, Revocation, &[1]);
        let cert = sign(&list, &issuers[0], 1, 91);
        let r = holding(&issuers, &[(0, &cert)]);
        let x = Exchange::new(r.clone());
        let lists = [list];
        let inputs = Inputs {
            snapshots: &lists,
            ..chosen()
        };
        assert!(x.run(&wallet, &inputs, &Seen::default()).answer);
        // An expired list, and one that is too old for the request.
        for change in [
            |r: &mut Request| r.until = 91,
            |r: &mut Request| r.checks.signed_status.as_mut().unwrap().max_age_seconds = 88,
        ] {
            let mut late = r.clone();
            change(&mut late);
            let refused = StoredRequest::create_pq(late, ACCEPTED).err();
            assert_eq!(refused, Some(Error::Window));
        }
        // No list, another list, and a holder without the expanded one.
        assert!(x.present(&wallet, &chosen()).is_err());
        let mut unlisted = r.clone();
        unlisted.checks.signed_status = Some(policy(&[]));
        assert!(StoredRequest::create_pq(unlisted, ACCEPTED).is_err());
        let elsewhere = tree(OTHER, Revocation, &[1]);
        let other = holding(&issuers, &[(0, &sign(&elsewhere, &issuers[0], 1, 91))]);
        assert!(Exchange::new(other.clone())
            .present(&wallet, &inputs)
            .is_err());
        // The set bit of the holder's own entry.
        let set = [tree(URL, Revocation, &[BLOCK + 2])];
        let cert = sign(&set[0], &issuers[0], 1, 91);
        let revoked = holding(&issuers, &[(0, &cert)]);
        let inputs = Inputs {
            snapshots: &set,
            ..chosen()
        };
        assert!(select(&revoked, &[&wallet[0]], &inputs).is_err());
        let mut plain = r.clone();
        plain.checks.signed_status = None;
        let mut rel = select(&plain, &[&wallet[0]], &chosen()).unwrap();
        let mut bypass = |r: &Request, tree: &Snapshot| {
            let plan = r.admit(r.verification_key).unwrap();
            let own = &rel.statement;
            let (answer, commitment) = (own.answer, own.pq_commitment);
            rel.statement = crate::statement::Statement::new(
                r,
                &plan,
                answer,
                Default::default(),
                Default::default(),
            );
            rel.statement.pq_commitment = commitment;
            let slot = &mut rel.slots[0];
            slot.entries[0] = Some(wallet[0].entries()[0]);
            slot.paths[0] = tree.unchecked_path(BLOCK + 2);
            (slot.status_root, slot.status_rest) = (1, 5);
            holds(rel.clone())
        };
        assert!(bypass(&r, &lists[0]));
        assert!(!bypass(&revoked, &set[0]));
        assert!(!bypass(&other, &elsewhere));
    }

    #[test]
    fn two_credentials_have_their_own_lists() {
        let doc = |i: u8, url: &str, more: &str| {
            age(i, &["2009-05-23"]) + &entry(url, "a", "revocation", 2 + u32::from(i)) + more
        };
        let suspended = entry(URL, "b", "suspension", 7);
        for full in [false, true] {
            let more = if full { suspended.as_str() } else { "" };
            let (issuers, wallet) = wallet(
                columns::SCHEMA,
                &[(1, doc(1, URL, more)), (2, doc(2, OTHER, ""))],
            );
            let trees = [
                tree(URL, Revocation, &[0]),
                tree(OTHER, Revocation, &[1]),
                tree(URL, Suspension, &[2]),
            ];
            let certs = [(0, 1, 91), (1, 2, 91), (2, 1, 91)]
                .map(|(t, i, expires)| sign(&trees[t], &issuers[i - 1], i as u8, expires));
            let mut lists = vec![(0, &certs[0]), (1, &certs[1])];
            if full {
                lists.insert(1, (0, &certs[2]));
            }
            let mut r = holding(&issuers, &lists);
            r.min_credentials = 2;
            let requires = r.checks.signed_status.as_ref().unwrap();
            assert_eq!(requires.requires_full_paths(), full);
            let inputs = Inputs {
                snapshots: &trees,
                ..chosen()
            };
            let x = Exchange::new(r.clone());
            assert!(x.run(&wallet, &inputs, &Seen::default()).answer);
            // The lists of the two issuers trade places.
            let traded = holding(&issuers, &[(0, &certs[1]), (1, &certs[0])]);
            let refused = StoredRequest::create_pq(traded, ACCEPTED).err();
            assert_eq!(refused, Some(Error::Issuer));

            let rel = select(&r, &[&wallet[0], &wallet[1]], &inputs).unwrap();
            assert!(holds(rel.clone()));
            let changes: Vec<fn(&mut Relation)> = vec![
                |r| r.slots[0].entries[0].as_mut().unwrap().index += 1,
                |r| r.slots[0].paths[0].nodes[0][0] += Fr::from(1),
                |r| r.slots[0].paths[0].nodes[4][2] += Fr::from(1),
                |r| r.slots[1].paths[0].nodes[2][1] += Fr::from(1),
                |r| r.slots[1].index = 0,
                // The padding after the last issuer names the first one, and
                // its position has no list.
                |r| r.slots[0].index = 15,
                |r| r.statement.signed_lists.swap(0, 5),
                |r| r.statement.signed_lists[0] += Fr::from(1),
                |r| r.statement.signed_lists[1] += Fr::from(1),
            ];
            for (i, change) in changes.iter().enumerate() {
                let mut wrong = rel.clone();
                change(&mut wrong);
                assert!(!holds(wrong), "{full} {i}");
            }
            // A light opening takes the address and the purpose from the list.
            if full {
                for change in [
                    |e: &mut columns::Entry| e.url[0] += Fr::from(1),
                    |e: &mut columns::Entry| {
                        e.purpose = match e.purpose {
                            Suspension => Revocation,
                            _ => Suspension,
                        }
                    },
                ] {
                    let mut wrong = rel.clone();
                    change(wrong.slots[0].entries[0].as_mut().unwrap());
                    assert!(!holds(wrong));
                }
            } else {
                let changes: Vec<fn(&mut Slot)> = vec![
                    |s| s.status_list = 1 - s.status_list,
                    |s| s.status_list = 6,
                    |s| s.status_root += 1,
                    |s| s.status_root = 53,
                    |s| s.status_rest += 1,
                ];
                for (i, change) in changes.iter().enumerate() {
                    for slot in 0..2 {
                        let mut wrong = rel.clone();
                        change(&mut wrong.slots[slot]);
                        assert!(!holds(wrong), "{slot} {i}");
                    }
                }
                let e = evidence(x.request(), &wallet, &inputs).unwrap();
                each_public_word_is_bound(x.request(), &e, |s| s.signed_lists[..20].to_vec());
            }
        }
    }
}

mod pseudonyms {
    use super::*;

    fn voting(uses: u8) -> Pseudonym {
        Pseudonym {
            label: "vote-2027-03".into(),
            uses,
        }
    }

    fn holder(seed: u8) -> HolderSecret {
        HolderSecret::from_seed([seed; 32])
    }

    /// Facts of issuer `i` about the holder `seed`, if one is named.
    fn doc(i: u8, seed: Option<u8>) -> (u8, String) {
        let bound = seed.map(pq_binding).unwrap_or_default();
        (i, age(i, &["2009-05-23"]) + &bound)
    }

    fn scoped(docs: &[(u8, String)]) -> (Request, Vec<Imported>) {
        let (issuers, wallet) = wallet(columns::SCHEMA, docs);
        let mut r = pq_request(issuers, QUERY);
        r.max_credentials = docs.len() as u8;
        r.checks.pseudonym = Some(voting(2));
        (r, wallet)
    }

    #[test]
    fn values_and_scopes_are_fixed() {
        let policy = voting(2);
        let scope = policy.scope("https://shop.example", true);
        assert_eq!(scope, PINNED_SCOPE.map(Fr::from));
        assert_ne!(scope, policy.scope("https://shop.example", false));
        let opening = Opening {
            secret: Fr::from(7),
            index: Fr::from(1),
        };
        // Another tag or word order would reset every pseudonym.
        let value = opening.value(scope, true);
        let hex: String = field_bytes(value).map(|b| format!("{b:02x}")).concat();
        assert_eq!(hex, PINNED_VALUE);
        assert_ne!(value, opening.value(scope, false));
    }
    const PINNED_SCOPE: [u128; 2] = [
        188814328599459746100941393760020556436,
        324429929377329402540388043316040651299,
    ];
    const PINNED_VALUE: &str = "108304b94071d5b1cbce32dd4e7811ece4faa1901fb20b4835afefbcd16ed88c";

    #[test]
    fn every_secret_counts_and_the_use_number_has_a_range() {
        let one = Fr::from(1);
        for (secret, index, uses, valid) in [
            (Fr::from(0), Fr::from(0), 1, true),
            (-one, Fr::from(254), 255, true),
            (one, one, 2, true),
            (one, one, 1, false),
            (one, -one, 2, false),
            (one, Fr::from(2), 2, false),
            (one, Fr::from(255), 255, false),
        ] {
            let cs = ConstraintSystem::new_ref();
            let opening = Opening { secret, index };
            let scope = [11, 13].map(Fr::from);
            let words = [scope[0], scope[1], uses.into(), opening.value(scope, true)]
                .map(|v| Wire::new_input(cs.clone(), || Ok(v)).unwrap());
            let value = opening.enforce_registry(&cs, &words);
            if valid {
                let own = sparq_zk::poseidon2::hash(&[registry::HOLDER.into(), secret]);
                assert_eq!(value.unwrap().value().unwrap(), own);
                each_witness_is_bound(&cs, 0);
            } else {
                assert!(value.is_err() || !cs.is_satisfied().unwrap());
            }
        }
    }

    #[test]
    fn every_credential_has_the_same_holder() {
        let docs = [
            doc(1, Some(9)),
            doc(2, Some(9)),
            doc(2, Some(8)),
            doc(2, None),
        ];
        let (mut r, wallet) = scoped(&docs);
        r.max_credentials = 2;
        let keys = [holder(9), holder(8)];
        let inputs = Inputs {
            holder_secrets: &keys,
            choose_use: Some(&|_, _| Some(1)),
            ..chosen()
        };
        let good = select(&r, &[&wallet[0], &wallet[1]], &inputs).unwrap();
        assert!(holds(good.clone()));
        assert!(holds(select(&r, &[&wallet[0]], &inputs).unwrap()));
        let plan = r.admit(r.verification_key).unwrap();
        for wrong in [&wallet[2], &wallet[3]] {
            assert!(select(&r, &[&wallet[0], wrong], &inputs).is_err());
            // Both credentials in one witness, past the wallet's own check.
            let mut plain = r.clone();
            plain.checks.pseudonym = None;
            let mut mixed = select(&plain, &[&wallet[0], wrong], &chosen()).unwrap();
            assert!(holds(mixed.clone()));
            let commitment = mixed.statement.pq_commitment;
            mixed.statement = crate::statement::Statement::new(
                &r,
                &plan,
                mixed.statement.answer,
                Default::default(),
                Default::default(),
            );
            mixed.statement.pq_commitment = commitment;
            mixed.statement.pseudonym = good.statement.pseudonym;
            mixed.pseudonym = good.pseudonym.clone();
            assert!(!holds(mixed));
        }
        // A secret of another holder with its own correct pseudonym.
        let mut other = good.clone();
        other.pseudonym.secret = keys[1].value();
        let [hi, lo, _, n] = other.statement.pseudonym.as_mut().unwrap();
        *n = other.pseudonym.value([*hi, *lo], true);
        assert!(!holds(other));
        let changes: [fn(&mut Relation); 8] = [
            |r| r.statement.pseudonym.as_mut().unwrap()[0] += Fr::from(1),
            |r| r.statement.pseudonym.as_mut().unwrap()[1] += Fr::from(1),
            |r| r.statement.pseudonym.as_mut().unwrap()[2] = Fr::from(1),
            |r| r.statement.pseudonym.as_mut().unwrap()[3] += Fr::from(1),
            |r| r.pseudonym.secret += Fr::from(1),
            |r| r.pseudonym.index = Fr::from(0),
            |r| r.slots[0].holder[0] += Fr::from(1),
            |r| r.slots[1].holder[0] += Fr::from(1),
        ];
        for (i, change) in changes.iter().enumerate() {
            let mut wrong = good.clone();
            change(&mut wrong);
            assert!(!holds(wrong), "{i}");
        }
    }

    #[test]
    fn uses_are_counted_in_their_scope() {
        for issuers in [1, 2] {
            let docs: Vec<_> = (1..=issuers).map(|i| doc(i, Some(9))).collect();
            let (r, wallet) = scoped(&docs);
            let keys = [holder(9)];
            let classic = [keypair_from_seed(&[9; 32])];
            let store = Seen::default();
            let present = |x: &Exchange, index: Option<u8>| {
                let choose = |domain: &str, policy: &Pseudonym| {
                    assert_eq!(domain, x.request().domain);
                    assert_eq!(Some(policy), x.request().checks.pseudonym.as_ref());
                    index
                };
                let inputs = Inputs {
                    holder_secrets: &keys,
                    choose_use: Some(&choose),
                    ..chosen()
                };
                x.present(&wallet, &inputs)
            };
            let x = Exchange::new(r.clone());
            let bytes = present(&x, Some(0)).unwrap();
            let first = x.accept(&bytes, &store).unwrap();
            assert!(first.answer && first.pseudonym.is_some());
            assert_eq!(x.accept(&bytes, &store).err(), Some(Error::Replay));
            // The same use in another request, then the next one.
            let y = Exchange::new(r.clone());
            let again = present(&y, Some(0)).unwrap();
            assert_eq!(y.accept(&again, &store).err(), Some(Error::Replay));
            let fresh = y.accept(&again, &Seen::default()).unwrap();
            assert_eq!(fresh.pseudonym, first.pseudonym);
            let next = present(&y, Some(1)).unwrap();
            let next = y.accept(&next, &store).unwrap();
            assert_ne!(next.pseudonym, first.pseudonym);
            // No use is left, the holder declines, and no secret fits.
            assert_eq!(present(&y, Some(2)).err(), Some(Error::Refused));
            assert_eq!(present(&y, None).err(), Some(Error::Refused));
            for inputs in [
                Inputs {
                    holder_secrets: &keys,
                    ..chosen()
                },
                Inputs {
                    keys: &classic,
                    choose_use: Some(&|_, _| Some(1)),
                    ..chosen()
                },
            ] {
                assert_eq!(y.present(&wallet, &inputs).err(), Some(Error::Refused));
            }
            // Other scopes give other values.
            let mut values = vec![first.pseudonym, next.pseudonym];
            for change in [
                |r: &mut Request| r.domain = "https://other.example".into(),
                |r: &mut Request| r.checks.pseudonym.as_mut().unwrap().label.push('x'),
            ] {
                let mut r = r.clone();
                change(&mut r);
                let z = Exchange::new(r);
                let bytes = present(&z, Some(0)).unwrap();
                let value = z.accept(&bytes, &store).unwrap().pseudonym;
                assert!(!values.contains(&value));
                values.push(value);
            }
        }
    }

    #[test]
    fn a_disclosed_value_cannot_change() {
        let (r, wallet) = scoped(&[doc(1, Some(9))]);
        let r = keyed(r);
        let keys = [holder(9)];
        let inputs = Inputs {
            holder_secrets: &keys,
            choose_use: Some(&|_, _| Some(0)),
            ..chosen()
        };
        let e = evidence(&r, &wallet, &inputs).unwrap();
        crate::pq::verify(&r, &e).unwrap();
        let n = crate::status::field(&e.pseudonym.unwrap()).unwrap();
        let mut alias = n.into_bigint();
        assert!(!alias.add_with_carry(&Fr::MODULUS));
        for value in [
            None,
            Some([255; 32]),
            Some(alias.to_bytes_be().try_into().unwrap()),
            Some(field_bytes(n + Fr::from(1))),
        ] {
            let mut wrong = e.clone();
            wrong.pseudonym = value;
            assert!(crate::pq::verify(&r, &wrong).is_err());
        }
        for change in [
            |r: &mut Request| r.domain.push('x'),
            |r: &mut Request| r.checks.pseudonym.as_mut().unwrap().label.push('x'),
            |r: &mut Request| r.checks.pseudonym.as_mut().unwrap().uses += 1,
            |r: &mut Request| r.checks.pseudonym = None,
        ] {
            let mut other = r.clone();
            change(&mut other);
            assert!(crate::pq::verify(&keyed(other), &e).is_err());
        }
        each_public_word_is_bound(&r, &e, |s| s.pseudonym.unwrap().to_vec());
        // The mode replaces holder binding and needs a credential.
        for change in [
            |r: &mut Request| r.checks.holder_binding = Some(vec![]),
            |r: &mut Request| r.min_credentials = 0,
            |r: &mut Request| r.checks.pseudonym.as_mut().unwrap().uses = 0,
        ] {
            let mut other = r.clone();
            change(&mut other);
            let refused = StoredRequest::create_pq(other, ACCEPTED).err();
            assert_eq!(refused, Some(Error::UnsupportedChecks));
        }
    }
}

/// One request with all three checks over two credentials.
#[test]
fn the_three_checks_work_together() {
    let urls = [URL, "https://list.example/other"];
    let docs = [(1, "b"), (2, "a")].map(|(i, subject)| {
        let entry = status(3, "a", "revocation").replace(URL, urls[usize::from(i) - 1]);
        let fact = format!(
            "<urn:{subject}> <urn:payments:amount> \"{i}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n"
        );
        (i, age(i, &[]) + &fact + &entry + &pq_binding(9))
    });
    let (issuers, wallet) = wallet(columns::NUMERIC_SCHEMA, &docs);
    let bytes = vec![0; Snapshot::MIN_SIGNED_BITS as usize / 8];
    let trees = urls
        .map(|url| Snapshot::new(url, &[Revocation], &bytes, Snapshot::MIN_SIGNED_BITS).unwrap());
    let lists = (0..2)
        .map(|i| StatusList {
            issuer: i,
            snapshot: trees[i]
                .sign_registry(&issuers[i], &Authority::new(i as u8 + 1).secret, 1, 91)
                .unwrap(),
        })
        .collect();
    let query = "PREFIX : <urn:payments:> SELECT ?s { ?s :amount ?x } ORDER BY ?s LIMIT 1";
    let mut r = pq_request(issuers, query);
    r.max_credentials = 2;
    r.checks.conditions = vec![ShortIri];
    r.checks.signed_status = Some(SignedStatus {
        max_age_seconds: 89,
        lists,
    });
    r.checks.pseudonym = Some(Pseudonym {
        label: "order".into(),
        uses: 1,
    });
    let keys = [HolderSecret::from_seed([9; 32])];
    let inputs = Inputs {
        allow_conditions: true,
        holder_secrets: &keys,
        snapshots: &trees,
        choose_use: Some(&|_, _| Some(0)),
        ..chosen()
    };
    let accepted = Exchange::new(r).run(&wallet, &inputs, &Seen::default());
    assert_eq!(accepted.conditions, [ShortIri]);
    assert!(accepted.pseudonym.is_some());
    let rows = accepted.select.unwrap().rows;
    assert_eq!(rows[0][0].as_ref().unwrap().to_string(), "<urn:a>");
}
