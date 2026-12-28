use super::*;
use crate::service::{AcceptOnce, StoredRequest};
use columns::Purpose::{Revocation, Suspension};
use serde_json::{json, Value};

const OTHER: &str = "https://list.example/other";
const THIRD: &str = "https://list.example/third";
const MIN: u32 = Snapshot::MIN_SIGNED_BITS as u32;
const BLOCK: u32 = 19_683;

fn list(i: u8, url: &str, purpose: Purpose, len: u32, set: &[u32]) -> (Snapshot, SignedSnapshot) {
    let mut bytes = vec![0; len.div_ceil(8) as usize];
    for &j in set {
        bytes[j as usize / 8] |= 0x80 >> (j % 8);
    }
    let tree = Snapshot::new(url, &[purpose], &bytes, len.into()).unwrap();
    let cert = tree
        .sign(&issuer(i), &keypair_from_seed(&[i; 32]), 1, 91)
        .unwrap();
    let read = SignedSnapshot::read(&issuer(i), &cert.encode()).unwrap();
    assert_eq!(read, cert);
    assert!(read.matches(&tree));
    (tree, read)
}

fn signed(keys: u8, certs: &[(usize, &SignedSnapshot)]) -> Request {
    let mut r = request([1; 32]);
    r.issuers = (1..=keys).map(issuer).collect();
    let lists = certs
        .iter()
        .map(|&(issuer, s)| StatusList {
            issuer,
            snapshot: s.clone(),
        })
        .collect();
    r.checks.signed_status = Some(SignedStatus {
        max_age_seconds: 89,
        lists,
    });
    r
}

fn single(i: u8, url: &str, index: u32, date: &str) -> Credential {
    let mut doc = licence(i, &[date], true).document;
    doc += &status(index, "a", "revocation").replace(URL, url);
    issue(i, &doc, times())
}

fn fields(r: &Request) -> Result<()> {
    r.check_fields(r.verification_key)
}

#[test]
fn signed_authority_freshness_and_policy() {
    let (tree, cert) = list(1, URL, Revocation, MIN, &[1]);
    let (_, other) = list(1, OTHER, Revocation, MIN, &[2]);
    let (_, suspend) = list(1, URL, Suspension, MIN, &[]);
    let (_, second) = list(2, THIRD, Revocation, MIN, &[]);
    assert_eq!(cert.list(), (URL, Revocation, 1));
    assert!(!other.matches(&tree));
    assert!(tree
        .sign(&issuer(1), &keypair_from_seed(&[2; 32]), 1, 91)
        .is_err());
    assert!(tree
        .sign(&issuer(1), &keypair_from_seed(&[1; 32]), 1, 1)
        .is_err());
    assert!(snapshot()
        .sign(&issuer(1), &keypair_from_seed(&[1; 32]), 1, 91)
        .is_err());
    let short = Snapshot::new(URL, &[Revocation], &[0], 8).unwrap();
    assert!(short
        .sign(&issuer(1), &keypair_from_seed(&[1; 32]), 1, 91)
        .is_err());
    for wrong in [
        issuer(2),
        Issuer {
            method: issuer(2).method,
            ..issuer(1)
        },
        Issuer {
            iri: issuer(2).iri,
            ..issuer(1)
        },
        Issuer {
            schema: columns::WIDE_SCHEMA,
            ..issuer(1)
        },
        Issuer {
            key: issuer(2).key,
            ..issuer(1)
        },
    ] {
        assert!(SignedSnapshot::read(&wrong, &cert.encode()).is_err());
    }
    let decode = |s: &SignedSnapshot| serde_json::from_slice::<Value>(&s.encode()).unwrap();
    let original = decode(&cert);
    for (k, value) in [
        ("url", json!(OTHER)),
        ("purpose", json!("suspension")),
        ("purpose", json!("unknown")),
        ("bits", json!(MIN + 1)),
        ("bits", json!(MIN - 1)),
        ("bits", json!(Snapshot::MAX_BITS + 1)),
        ("asOf", json!(0)),
        ("expires", json!(92)),
        ("roots", decode(&other)["roots"].clone()),
        ("roots", json!("")),
        ("signature", decode(&second)["signature"].clone()),
        ("signature", json!("bad")),
        ("extra", Value::Null),
    ] {
        let mut v = original.clone();
        v[k] = value;
        assert!(
            SignedSnapshot::read(&issuer(1), crate::compact_json(&v).as_bytes()).is_err(),
            "{k}"
        );
    }
    let good = signed(2, &[(0, &cert), (0, &other), (0, &suspend), (1, &second)]);
    fields(&good).unwrap();
    for mut bad in [
        signed(1, &[]),
        signed(1, &[(0, &cert), (0, &cert)]),
        signed(1, &[(0, &other), (0, &cert)]),
        signed(1, &[(0, &suspend), (0, &cert)]),
        signed(1, &[(0, &suspend)]),
        signed(2, &[(0, &cert)]),
        signed(2, &[(1, &second), (0, &cert)]),
        signed(1, &[(0, &second)]),
        signed(1, &[(1, &cert)]),
    ] {
        assert!(fields(&bad).is_err());
        bad.verification_key = [0; 32];
        assert!(Setup::generate_for(&bad).is_err());
    }
    for edit in [
        |r: &mut Request| r.checks.signed_status.as_mut().unwrap().max_age_seconds -= 1,
        |r: &mut Request| r.from = 0,
        |r: &mut Request| r.until = 91,
        |r: &mut Request| {
            r.checks.status = Some(StatusPolicy {
                accepted: vec![[1; 32]],
                allow_missing: true,
            })
        },
        |r: &mut Request| r.input_commitment = Some([0; 32]),
        |r: &mut Request| {
            r.issuers[0].key =
                IssuerKey::Linkable(columns::link::SigningKey::ed25519([1; 32]).public_key())
        },
    ] {
        let mut bad = signed(1, &[(0, &cert)]);
        edit(&mut bad);
        assert!(fields(&bad).is_err());
    }
    let future = tree
        .sign(&issuer(1), &keypair_from_seed(&[1; 32]), 2, 120)
        .unwrap();
    let expired = tree
        .sign(&issuer(1), &keypair_from_seed(&[1; 32]), 1, 90)
        .unwrap();
    let old = tree
        .sign(&issuer(1), &keypair_from_seed(&[1; 32]), 0, 120)
        .unwrap();
    for invalid in [&future, &expired, &old] {
        assert_eq!(fields(&signed(1, &[(0, invalid)])), Err(Error::Window));
    }
}

#[test]
fn signed_age_class_and_paths() {
    let base = crate::artifacts::dimensions(crate::admission::Shape::BASE);
    for len in [MIN, Snapshot::MAX_BITS as u32] {
        let (tree, cert) = list(1, URL, Revocation, len, &[0, 7, 80, BLOCK]);
        let r = signed(1, &[(0, &cert)]);
        let shape = r.shape().unwrap();
        let dims = crate::artifacts::dimensions(shape.clone());
        assert_eq!(dims.2, base.2);
        let t = local(shape);
        let inputs = Inputs {
            snapshots: &[tree],
            ..Default::default()
        };
        for index in [1, 8, 81, BLOCK - 1, BLOCK + 1, len - 1] {
            let c = Imported::import(&single(1, URL, index, "1990-01-01")).unwrap();
            let proof = relation(&r, &[&c], &inputs);
            assert!(valid(&t, proof), "{index}");
        }
        let (_, other) = list(1, OTHER, Revocation, MIN, &[]);
        assert_eq!(
            fields(&signed(1, &[(0, &cert), (0, &other)])).is_err(),
            len != MIN
        );
    }
    let mut r = signed(1, &[]);
    let lists = &mut r.checks.signed_status.as_mut().unwrap().lists;
    for n in 0..8 {
        let (_, cert) = list(1, &format!("{URL}/{n}"), Revocation, MIN, &[]);
        lists.push(StatusList {
            issuer: 0,
            snapshot: cert,
        });
    }
    let extra = lists.pop().unwrap();
    fields(&r).unwrap();
    assert_eq!(crate::artifacts::dimensions(r.shape().unwrap()).2, base.2);
    r.checks.signed_status.as_mut().unwrap().lists.push(extra);
    assert_eq!(fields(&r), Err(Error::Capacity));
    let (_, suspend) = list(1, URL, Suspension, MIN, &[]);
    r.checks.signed_status.as_mut().unwrap().lists[7].snapshot = suspend.clone();
    fields(&r).unwrap();
    let (_, extra) = list(1, OTHER, Suspension, MIN, &[]);
    r.checks
        .signed_status
        .as_mut()
        .unwrap()
        .lists
        .push(StatusList {
            issuer: 0,
            snapshot: extra,
        });
    assert!(fields(&r).is_err());
}

// Keep the actual signature, dataset, chosen credential and statement.
// Supply status witnesses directly, including ones the wallet refuses.
fn unchecked(r: &Request, c: &Credential, trees: &[&Snapshot], root: usize) -> Relation {
    let plan = r.admit(r.verification_key).unwrap();
    let mut plain = r.clone();
    plain.checks.signed_status = None;
    let mut proof = Relation::select(
        &plain,
        &plan,
        &[&Imported::import(c).unwrap()],
        &Inputs::default(),
    )
    .unwrap();
    proof.statement = crate::statement::Statement::new(
        r,
        &plan,
        proof.statement.answer,
        proof.statement.commitment,
        Default::default(),
    );
    let slot = &mut proof.slots[0];
    slot.status_root = root;
    for (i, e) in columns::open(c).unwrap().entries.into_iter().enumerate() {
        slot.entries[i] = Some(e);
        let which = usize::from(trees.len() > 1 && e.purpose == Suspension);
        slot.paths[i] = trees[which].unchecked_path(e.index);
    }
    proof
}

fn refused(r: &Request, c: &Credential, snapshots: &[Snapshot]) {
    let w = Imported::import(c).unwrap();
    let p = r.admit(r.verification_key).unwrap();
    let inputs = Inputs {
        snapshots,
        ..Default::default()
    };
    assert!(Relation::select(r, &p, &[&w], &inputs).is_err());
}

#[test]
fn signed_padding_and_set_bits() {
    let (rev, cert) = list(1, URL, Revocation, MIN, &[0, 7, 80, BLOCK]);
    let (susp, sc) = list(1, URL, Suspension, MIN, &[1]);
    let trees = [rev, susp];
    for r in [signed(1, &[(0, &cert)]), signed(1, &[(0, &cert), (0, &sc)])] {
        let t = local(r.shape().unwrap());
        for index in [0, 7, 80, BLOCK, MIN - 1, MIN, MIN + 81, BLOCK * 7] {
            let c = single(1, URL, index, "1990-01-01");
            let candidate = unchecked(&r, &c, &[&trees[0]], (index / BLOCK) as usize);
            let expected = index == MIN - 1;
            assert_eq!(valid(&t, candidate), expected, "{index}");
            if !expected {
                refused(&r, &c, &trees);
            }
        }
        let double = checked(1, None, 2);
        refused(&r, &double, &trees);
        assert!(!valid(
            &t,
            unchecked(&r, &double, &[&trees[0], &trees[1]], 0)
        ));
        let missing = licence(1, &["1990-01-01"], true);
        refused(&r, &missing, &trees);
        assert!(!valid(&t, unchecked(&r, &missing, &[], 0)));
    }
}

#[test]
fn signed_issuer_list_and_entry_are_one_choice() {
    let (first, a) = list(1, URL, Revocation, MIN, &[0]);
    let (next, b) = list(1, OTHER, Revocation, MIN, &[1]);
    let (susp, s) = list(1, URL, Suspension, MIN, &[4]);
    let (last, c) = list(2, THIRD, Revocation, MIN, &[3]);
    let trees = [first, next, susp, last];
    let light = signed(2, &[(0, &a), (0, &b), (1, &c)]);
    let full = signed(2, &[(0, &a), (0, &b), (0, &s), (1, &c)]);
    assert!(!light
        .checks
        .signed_status
        .as_ref()
        .unwrap()
        .requires_full_paths());
    assert!(full
        .checks
        .signed_status
        .as_ref()
        .unwrap()
        .requires_full_paths());
    let inputs = Inputs {
        snapshots: &trees,
        ..Default::default()
    };
    let single_a = single(1, URL, 2, "1990-01-01");
    let double = checked(1, None, 2);
    for r in [&light, &full] {
        let t = local(r.shape().unwrap());
        assert!(valid(&t, unchecked(r, &single_a, &[&trees[0]], 0)));
        assert_eq!(
            valid(&t, unchecked(r, &double, &[&trees[0], &trees[2]], 0)),
            r == &full
        );
        if r == &light {
            refused(r, &double, &trees);
        }
        let one = Imported::import(&single_a).unwrap();
        let proof = relation(r, &[&one], &inputs);
        assert!(valid(&t, proof.clone()));
        refused(r, &single_a, &trees[1..]);
        for wrong in [
            single(2, URL, 2, "1990-01-01"),
            single(1, "https://other.example/unlisted", 2, "1990-01-01"),
            issue(
                1,
                &single_a
                    .document
                    .replace("revocation", "suspension")
                    .replace(URL, OTHER),
                times(),
            ),
        ] {
            refused(r, &wrong, &trees);
            assert!(!valid(&t, unchecked(r, &wrong, &[&trees[0]], 0)));
        }
        let mut wrong = proof.clone();
        wrong.slots[0].entries[0].as_mut().unwrap().index += 1;
        assert!(!valid(&t, wrong));
        for level in 0..if r == &light { 5 } else { 9 } {
            for child in 0..3 {
                let mut wrong = proof.clone();
                wrong.slots[0].paths[0].nodes[level][child] += Fr::from(1);
                assert!(!valid(&t, wrong));
            }
        }
        let mut swapped = proof.clone();
        if r == &light {
            let start = swapped.statement.signed_lists.len() - 54;
            swapped.statement.signed_lists.swap(start, start + 7);
            for i in 1..6 {
                let mut bad = proof.clone();
                bad.statement.signed_lists[i] += Fr::from(1);
                assert!(!valid(&t, bad));
            }
            for root in [1, 7, 14, 21, 53] {
                let mut bad = proof.clone();
                bad.slots[0].status_root = root;
                assert!(!valid(&t, bad));
            }
            // Also try a second bit on an unused root. Its public root
            // is zero, so the chosen word alone cannot detect this.
            let mut z = proof.clone().assign(t.variables).unwrap();
            t.check(&z).unwrap();
            let mut blank = proof.clone();
            blank.slots[0].status_root = 53;
            let other = blank.assign(t.variables).unwrap();
            let at = z.iter().zip(&other).position(|(a, b)| a != b).unwrap();
            // Each bit is followed by its product with the public root.
            assert_eq!(z[at], Fr::from(1));
            let last = at + 2 * 53;
            assert_eq!(z[last], Fr::from(0));
            assert_eq!(other[last], Fr::from(1));
            z[last] = Fr::from(1);
            assert!(t.check(&z).is_err());
        } else {
            // The full relation accepts an unordered set per issuer.
            // Swap across owners so the selected entry loses its authorization.
            swapped.statement.signed_lists.swap(1, 7);
            let mut wrong = proof.clone();
            wrong.statement.signed_lists[0] = Fr::from(2);
            assert!(!valid(&t, wrong));
        }
        assert!(!valid(&t, swapped));
    }
}

#[test]
fn signed_subtree_words_bind_list_and_high_digits() {
    // Equal clear subtrees isolate the position tags from the tree contents.
    let (first, a) = list(1, URL, Revocation, MIN, &[]);
    let (second, b) = list(1, OTHER, Revocation, MIN, &[]);
    let r = signed(1, &[(0, &a), (0, &b)]);
    let t = local(r.shape().unwrap());
    let inputs = Inputs {
        snapshots: &[first, second],
        ..Default::default()
    };
    let c = Imported::import(&single(1, URL, 2, "1990-01-01")).unwrap();
    let proof = relation(&r, &[&c], &inputs);
    assert!(valid(&t, proof.clone()));
    let words = &proof.statement.signed_lists;
    let start = words.len() - 54;
    assert_eq!(words[0], Fr::from(14));
    let k = Fr::from(u64::from_be_bytes(*b"EXACTSW1"));
    assert_eq!(words[start + 1] - words[start], k);
    assert_eq!(words[start + 7] - words[start], k * Fr::from(81));
    for root in [1, 7] {
        let mut bad = proof.clone();
        bad.slots[0].status_root = root;
        assert!(!valid(&t, bad));
    }
    // Keep the URL prefix and issuer identical while changing only the
    // selected list position. The tagged word must still reject this.
    let mut bad = proof.clone();
    bad.statement.signed_lists.copy_within(1..6, 6);
    bad.slots[0].status_list = 1;
    assert!(!valid(&t, bad));
    for row in [1, 2, 6, 7] {
        let mut bad = proof.clone();
        bad.slots[0].status_list = row;
        assert!(!valid(&t, bad));
    }

    // The live-count bound must reject even an exact copy of the right
    // word at the first unused ordinal or at the very end of the array.
    for root in [14, 53] {
        let mut bad = proof.clone();
        bad.statement.signed_lists[start + root] = words[start];
        bad.slots[0].status_root = root;
        assert!(!valid(&t, bad));
    }
    let mut empty = proof;
    empty.statement.signed_lists[0] = Fr::from(0);
    assert!(!valid(&t, empty));
}

struct InWindow;
impl AcceptOnce for InWindow {
    fn accept_once(&self, _: Digest, from: u64, until: u64) -> Result<()> {
        assert_eq!((from, until), (1, 90));
        Ok(())
    }
}

#[test]
fn signed_one_setup_for_every_light_layout() {
    let (first, a) = list(1, URL, Revocation, MIN, &[0]);
    let initial = signed(1, &[(0, &a)]);
    let shape = initial.shape().unwrap();
    let dims = crate::artifacts::dimensions(shape.clone());
    assert_eq!(
        dims.2,
        crate::artifacts::dimensions(crate::admission::Shape::BASE).2
    );
    let setup = Setup::generate_for(&initial).unwrap();
    let verifier = setup.verifier().unwrap();
    let bytes = setup.encode();
    let mut cache = HolderCache::default();
    let holder = cache.prefetch(verifier.digest(), &bytes).unwrap();
    drop(setup);
    // The high bit is a valid signed-status header with no list counts.
    // Clearing it keeps the verifier pin but changes the local matrix.
    assert_eq!(bytes[2], 128);
    let mut changed = bytes.clone();
    changed[2] = 0;
    assert!(matches!(
        cache.prefetch(verifier.digest(), &changed),
        Err(Error::Plan)
    ));
    let mut length = None;
    let mut present = |r: Request, trees: &[Snapshot], url: &str, index| {
        assert_eq!(r.shape().unwrap(), shape);
        assert_eq!(r.explain().setup_bytes, bytes.len());
        let stored = StoredRequest::create(r, &verifier, [4; 32]).unwrap();
        let r = stored.request();
        let read = StoredRequest::read(stored.bytes(), r.issuers.clone(), &holder).unwrap();
        let doc = single(1, url, index, "1990-01-01");
        let inputs = Inputs {
            snapshots: trees,
            ..Default::default()
        };
        let answer = read
            .present_many(
                &holder,
                &r.domain,
                &[Imported::import(&doc).unwrap()],
                &inputs,
                Clock::new(r.until - 1).slot(),
                |_| Some(vec![0]),
            )
            .unwrap();
        assert!(
            stored
                .verify(&verifier, &answer, &r.domain, &InWindow)
                .unwrap()
                .answer
        );
        assert_eq!(*length.get_or_insert(answer.len()), answer.len());
    };
    let mut trees = vec![first];
    present(initial, &trees, URL, MIN - 1);
    let mut certs = vec![a];
    for i in 1..=6 {
        let url = format!("{URL}/{i}");
        let (tree, cert) = list(1, &url, Revocation, MIN, &[i]);
        trees.push(tree);
        certs.push(cert);
        if i == 1 || i == 6 {
            let refs = certs.iter().map(|s| (0, s)).collect::<Vec<_>>();
            present(signed(1, &refs), &trees, &url, MIN - 1);
        }
    }
    // Add a differently sized list at the front, moving both the row
    // and the first word of the previous last list.
    let (larger, other) = list(1, URL, Revocation, MIN * 2, &[]);
    present(
        signed(1, &[(0, &other), (0, &certs[6])]),
        &[larger, trees.pop().unwrap()],
        &format!("{URL}/6"),
        BLOCK + 1,
    );
    let max = Snapshot::MAX_BITS as u32;
    let (tree, cert) = list(1, URL, Revocation, max, &[0]);
    present(signed(1, &[(0, &cert)]), &[tree], URL, max - 1);
}

#[test]
fn signed_exchange_and_disclosure() {
    let (first, a) = list(1, URL, Revocation, MIN, &[0]);
    let (next, b) = list(1, OTHER, Revocation, MIN, &[1]);
    let (susp, s) = list(1, URL, Suspension, MIN, &[4]);
    let (last, c) = list(2, THIRD, Revocation, MIN, &[3]);
    let inputs = Inputs {
        snapshots: &[first, next, susp, last],
        ..Default::default()
    };
    let docs = [
        single(1, URL, 2, "1990-01-01"),
        single(1, OTHER, BLOCK + 8, "1990-01-01"),
        single(2, THIRD, MIN - 1, "1990-01-01"),
        single(1, URL, 5, "2010-01-01"),
        checked(1, None, 2),
        single(1, URL, 0, "2010-01-01"),
    ];
    let wallet = docs.each_ref().map(|c| Imported::import(c).unwrap());
    for full in [false, true] {
        let mut req = if full {
            signed(2, &[(0, &a), (0, &b), (0, &s), (1, &c)])
        } else {
            signed(2, &[(0, &a), (0, &b), (1, &c)])
        };
        req.max_credentials = 2;
        let setup = Setup::generate_for(&req).unwrap();
        let v = setup.verifier().unwrap();
        let bytes = setup.encode();
        assert_eq!(bytes.len(), req.explain().setup_bytes);
        let h = HolderCache::default().prefetch(v.digest(), &bytes).unwrap();
        drop(setup);
        if !full {
            let mut bad = bytes;
            // The former list partition must not be accepted as a header.
            bad.splice(7..7, [7, 7, 7, 0, 0, 0, 0]);
            assert!(HolderCache::default().prefetch(v.digest(), &bad).is_err());
        }
        let stored = StoredRequest::create(req, &v, [4; 32]).unwrap();
        let r = stored.request();
        let read = StoredRequest::read(stored.bytes(), r.issuers.clone(), &h).unwrap();
        assert_eq!(r, read.request());
        let mut message: Value = serde_json::from_slice(stored.bytes()).unwrap();
        let rows = &mut message["proofMethod"][0]["parameters"]["signedStatus"]["lists"];
        let x = rows[0]["roots"].take();
        rows[0]["roots"] = rows[1]["roots"].take();
        rows[1]["roots"] = x;
        assert!(StoredRequest::read(
            crate::compact_json(&message).as_bytes(),
            r.issuers.clone(),
            &h
        )
        .is_err());
        let present = |indices: Vec<usize>| {
            read.present_many(
                &h,
                &r.domain,
                &wallet,
                &inputs,
                Clock::new(r.until - 1).slot(),
                |_| Some(indices),
            )
        };
        assert!(present(vec![0, 5]).is_err());
        let mut cases = vec![vec![0], vec![1], vec![2], vec![0, 2], vec![0], vec![3]];
        if full {
            cases.push(vec![4]);
        } else {
            assert!(present(vec![4]).is_err());
        }
        let mut reference: Option<(usize, Value)> = None;
        for indices in cases {
            let selected = indices.iter().map(|&i| &docs[i]).collect::<Vec<_>>();
            let ds = columns::dataset(&selected, &r.digest, METHOD).unwrap();
            let nq = ds.iter().map(|q| format!("{q} .\n")).collect::<String>();
            let graph = sparq_core::Graph::load_dataset(&nq, "nquads").unwrap();
            let expected = sparq_engine::ask(&graph, &r.query).unwrap();
            let response = present(indices).unwrap();
            assert_eq!(
                stored
                    .verify(&v, &response, &r.domain, &InWindow)
                    .unwrap()
                    .answer,
                expected
            );
            if expected {
                let mut doc: Value = serde_json::from_slice(&response).unwrap();
                if let Some((len, prior)) = &reference {
                    assert_eq!(response.len(), *len);
                    assert_ne!(doc["proof"]["proofValue"], prior["proof"]["proofValue"]);
                    assert_ne!(doc["inputCommitment"], prior["inputCommitment"]);
                    doc["proof"]["proofValue"] = prior["proof"]["proofValue"].clone();
                    doc["inputCommitment"] = prior["inputCommitment"].clone();
                    assert_eq!(doc, *prior);
                } else {
                    reference = Some((response.len(), doc));
                }
            }
        }
        let evidence = h
            .prove_many(
                r,
                &r.domain,
                &wallet,
                &inputs,
                |_| Some(vec![0]),
                |_, _| true,
            )
            .unwrap();
        for i in [0, 32, 96] {
            let mut bad = evidence.clone();
            bad.proof[i] ^= 1;
            assert!(v.verify(r, &bad).is_err());
        }
        let mut changed = r.clone();
        changed
            .checks
            .signed_status
            .as_mut()
            .unwrap()
            .max_age_seconds += 1;
        fields(&changed).unwrap();
        assert!(v.verify(&changed, &evidence).is_err());
        let mut changed = r.clone();
        changed.checks.signed_status = None;
        assert!(v.verify(&changed, &evidence).is_err());
        let mut changed = r.clone();
        let (_, replaced) = list(1, URL, Revocation, MIN, &[2]);
        changed.checks.signed_status.as_mut().unwrap().lists[0].snapshot = replaced;
        fields(&changed).unwrap();
        assert!(v.verify(&changed, &evidence).is_err());
        let altered = StoredRequest::create(changed, &v, [4; 32]).unwrap();
        assert!(altered
            .verify(&v, &present(vec![0]).unwrap(), &r.domain, &InWindow)
            .is_err());
    }
}
