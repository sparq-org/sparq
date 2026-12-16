use super::*;
use crate::{
    artifacts::local,
    service::{AcceptOnce, StoredRequest},
};
use columns::link::{self, SigningKey};
use std::sync::{Arc, Mutex};

fn native(key: &SigningKey, salt: u8, dates: &[&str]) -> link::Credential {
    link::issue(
        &licence(1, dates, false).document,
        &issuer(1).method,
        key,
        [salt; 32],
        Default::default(),
    )
    .unwrap()
}

fn template(key: &SigningKey) -> Request {
    let mut r = request([1; 32]);
    r.issuers.truncate(1);
    r.issuers[0].key = IssuerKey::Linkable(key.public_key());
    r
}

#[test]
fn import_and_shape() {
    for sign in [SigningKey::ed25519, SigningKey::ml_dsa44] {
        let key = sign([7; 32]);
        let r = template(&key);
        assert_ne!(r.shape().unwrap(), request([1; 32]).shape().unwrap());
        let mut mixed = r.clone();
        mixed.issuers.push(issuer(2));
        assert!(mixed.admit(r.verification_key).is_err());
        mixed.issuers.reverse();
        assert!(mixed.admit(r.verification_key).is_err());
        let mut optional = r.clone();
        optional.min_credentials = 0;
        assert!(optional.admit(r.verification_key).is_err());
        let doc = native(&key, 1, &["2009-05-23"]);
        let (o, m) = link::open(&doc).unwrap();
        assert!(doc.key.verify(m, &doc.signature));
        assert!(!doc.key.verify(m + Fr::from(1), &doc.signature));
        assert!(!sign([8; 32]).public_key().verify(m, &doc.signature));
        assert_ne!(m, link::open(&native(&key, 2, &["2009-05-23"])).unwrap().1);
        for change in [
            |d: &mut link::Credential| d.salt[0] ^= 1,
            |d: &mut link::Credential| d.signature[0] ^= 1,
            |d: &mut link::Credential| d.method.push('x'),
            |d: &mut link::Credential| d.times.created = Some(1),
            |d: &mut link::Credential| d.document = d.document.replace("2009", "2010"),
        ] {
            let mut bad = doc.clone();
            change(&mut bad);
            assert!(Imported::import_linkable(&bad).is_err());
        }
        let t = local(r.shape().unwrap());
        let c = Imported::import_linkable(&doc).unwrap();
        let p = Relation::prepare(&r, &r.admit(r.verification_key).unwrap(), &c).unwrap();
        assert_eq!(p.statement.revealed, [m]);
        assert_eq!(p.slots[0].table.roots, o.table.roots);
        assert!(checks::valid(&t, p.clone()));
        for change in [
            |p: &mut Relation| p.statement.revealed[0] += Fr::from(1),
            |p: &mut Relation| p.slots[0].salt[0] += Fr::from(1),
            |p: &mut Relation| p.slots[0].header[1] += Fr::from(1),
            |p: &mut Relation| p.slots[0].table.roots[0] += Fr::from(1),
            |p: &mut Relation| p.slots[0].dates.fill(0),
            |p: &mut Relation| p.slots[0].selected = false,
            |p: &mut Relation| p.statement.answer = false,
        ] {
            let mut bad = p.clone();
            change(&mut bad);
            assert!(!checks::valid(&t, bad));
        }
    }
}

#[derive(Default)]
struct Once(Mutex<bool>);
impl AcceptOnce for Once {
    fn accept_once(&self, _: Digest, _: u64, _: u64) -> Result<()> {
        if std::mem::replace(&mut *self.0.lock().unwrap(), true) {
            Err(Error::Replay)
        } else {
            Ok(())
        }
    }
}

#[test]
#[ignore = "live template setup, approval and carrier, run with --release"]
fn exchange() {
    let mut cache = HolderCache::default();
    let hidden = Setup::generate().unwrap();
    let hv = hidden.verifier().unwrap();
    let hp = cache.prefetch(hv.digest(), &hidden.encode()).unwrap();
    let hr = request(hv.digest());
    let he = hp
        .prove(&hr, &hr.domain, &[imported(1, &[], false)], |_| Some(0))
        .unwrap();
    let setup = Setup::generate_for(&template(&SigningKey::ed25519([7; 32]))).unwrap();
    let v = setup.verifier().unwrap();
    let mut artifact = setup.encode();
    let approved = cache.prefetch(v.digest(), &artifact).unwrap();
    assert!(Arc::ptr_eq(
        &cache.prefetch(hv.digest(), &hidden.encode()).unwrap().pk,
        &hp.pk
    ));
    artifact[2] ^= 2;
    assert!(cache.prefetch(v.digest(), &artifact).is_err());
    let inputs = Inputs {
        allow_linkable: true,
        ..Default::default()
    };
    for sign in [SigningKey::ed25519, SigningKey::ml_dsa44] {
        let key = sign([7; 32]);
        let r = template(&key);
        let stored = StoredRequest::create(r.clone(), &v, [3; 32]).unwrap();
        let local = StoredRequest::read(stored.bytes(), r.issuers.clone(), &approved).unwrap();
        assert!(StoredRequest::read(stored.bytes(), hr.issuers.clone(), &hp).is_err());
        let req = local.request();
        let doc = native(&key, 1, &["1990-01-01"]);
        let other = native(&key, 2, &["2009-05-23", "2010-01-01"]);
        let wallet = [Imported::import_linkable(&doc).unwrap()];
        assert!(matches!(
            local.present(&approved, &r.domain, &wallet, || 5, |_| Some(0)),
            Err(Error::Refused)
        ));
        assert!(approved
            .prove_many(req, &r.domain, &wallet, &inputs, |_| None)
            .is_err());
        assert!(approved
            .prove_many(req, &r.domain, &[imported(1, &[], false)], &inputs, |_| {
                Some(vec![0])
            })
            .is_err());
        let e = approved
            .prove_many(req, &r.domain, &wallet, &inputs, |_| Some(vec![0]))
            .unwrap();
        assert!(e.answer);
        assert_eq!(e.proof.len(), req.proof_len());
        assert_eq!(&e.proof[160..], doc.signature);
        assert!(hv.verify(&hr, &e).is_err());
        assert!(v.verify(req, &he).is_err());
        let mut under = r.clone();
        under.max_bytes = 200;
        assert!(matches!(
            StoredRequest::create(under, &v, [3; 32]),
            Err(Error::Capacity)
        ));
        for offset in [0, 32, 96, 128, 160, e.proof.len() - 1] {
            let mut bad = e.clone();
            bad.proof[offset] ^= 1;
            assert!(v.verify(req, &bad).is_err());
        }
        let mut bad = e.clone();
        bad.proof[128..160].fill(255);
        assert!(matches!(v.verify(req, &bad), Err(Error::Encoding)));
        bad = e.clone();
        bad.proof.push(0);
        assert!(v.verify(req, &bad).is_err());
        let mut wrong = req.clone();
        wrong.issuers[0].key = IssuerKey::Linkable(sign([8; 32]).public_key());
        assert!(matches!(v.verify(&wrong, &e), Err(Error::Credential)));
        let alt = link::open(&other).unwrap().1;
        bad = e.clone();
        bad.proof[128..160].copy_from_slice(&sparq_merkle_suite::poseidon::field_bytes(alt));
        bad.proof[160..].copy_from_slice(&other.signature);
        assert!(matches!(v.verify(req, &bad), Err(Error::Proof)));
        let fresh = StoredRequest::create(r.clone(), &v, [4; 32]).unwrap();
        assert!(v.verify(fresh.request(), &e).is_err());
        let mut sizes = vec![];
        for c in [&doc, &other, &native(&key, 3, &[])] {
            let w = [Imported::import_linkable(c).unwrap()];
            let wire = local
                .present_many(&approved, &r.domain, &w, &inputs, || 5, |_| Some(vec![0]))
                .unwrap();
            let store = Once::default();
            assert!(fresh.verify(&v, &wire, &r.domain, &store).is_err());
            let a = stored.verify(&v, &wire, &r.domain, &store).unwrap();
            assert_eq!(
                stored.verify(&v, &wire, &r.domain, &store),
                Err(Error::Replay)
            );
            let graph = sparq_core::Graph::load_str(&c.document, "ntriples").unwrap();
            assert_eq!(a.answer, sparq_engine::ask(&graph, &r.query).unwrap());
            let mut json: serde_json::Value = serde_json::from_slice(&wire).unwrap();
            use base64::Engine;
            let proof = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(&json["proof"]["proofValue"].as_str().unwrap()[1..])
                .unwrap();
            assert_ne!(&e.proof[..128], &proof[..128]);
            if c.signature == doc.signature {
                assert_eq!(&e.proof[128..], &proof[128..]);
            }
            if a.answer {
                json["proof"]["proofValue"] = serde_json::Value::Null;
                json["inputCommitment"] = serde_json::Value::Null;
                sizes.push((wire.len(), json));
            }
        }
        assert_eq!(sizes.len(), 2);
        assert_eq!(sizes[0], sizes[1]);
    }
}
