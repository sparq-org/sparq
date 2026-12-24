use super::*;
use crate::artifacts::pq_template;
use columns::registry::{self, Registry, SigningKey};
use sha2::Digest as _;

pub(crate) struct Authority {
    pub secret: SigningKey,
    pub iri: String,
    pub method: String,
}

/// Inputs of a holder that accepts any non-empty registry.
fn chosen<'a>() -> Inputs<'a> {
    Inputs {
        min_registry: 1,
        ..Default::default()
    }
}

impl Authority {
    pub fn new(i: u8) -> Self {
        Self {
            secret: SigningKey::from_seed([i; 32]),
            iri: format!("urn:authority:{i}"),
            method: format!("urn:key:{i}"),
        }
    }
    pub fn issue(&self, schema: u64, text: &str, salt: u8) -> (registry::Credential, Fr) {
        registry::issue(
            schema,
            text,
            &self.method,
            &self.secret,
            [salt; 32],
            Default::default(),
        )
        .unwrap()
    }
    pub fn issuer(&self, schema: u64, root: registry::Root) -> Issuer {
        Issuer {
            schema,
            iri: self.iri.clone(),
            method: self.method.clone(),
            key: IssuerKey::Registry {
                key: self.secret.public_key(),
                root,
            },
        }
    }
}

/// Issue each document, publish one registry per authority and import all.
pub(crate) fn wallet(schema: u64, docs: &[(u8, String)]) -> (Vec<Issuer>, Vec<Imported>) {
    let mut ids: Vec<u8> = docs.iter().map(|(i, _)| *i).collect();
    ids.sort_unstable();
    ids.dedup();
    let mut issuers = vec![];
    let mut wallet = vec![];
    for id in ids {
        let a = Authority::new(id);
        let issued: Vec<_> = docs
            .iter()
            .enumerate()
            .filter(|(_, (i, _))| *i == id)
            .map(|(n, (_, text))| a.issue(schema, text, n as u8 + 1))
            .collect();
        // Unrelated registry entries make the anonymity set non-trivial.
        let mut leaves: Vec<Fr> = (100..103u64).map(Fr::from).collect();
        leaves.extend(issued.iter().map(|(_, m)| *m));
        let reg = Registry::new(leaves).unwrap();
        let root = reg.sign(&a.secret, &a.method, schema, 1);
        for (c, m) in &issued {
            wallet.push(Imported::import_registry(c, &root, &reg.membership(*m).unwrap()).unwrap());
        }
        issuers.push(a.issuer(schema, root));
    }
    (issuers, wallet)
}

pub(crate) fn pq_request(issuers: Vec<Issuer>, query: &str) -> Request {
    let mut r = request([1; 32]);
    r.issuers = issuers;
    r.query = query.into();
    r.max_bytes = 1 << 20;
    r
}

fn satisfied_pq(r: Relation) -> bool {
    let (_, t) = pq_template(&r.statement.shape).unwrap();
    let z = r.assign_with(t.variables, false).unwrap();
    t.check(&z).is_ok()
}

fn age(i: u8, dates: &[&str]) -> String {
    licence(i, dates, true).document
}

#[test]
fn registry_relation_is_exact() {
    let (issuers, wallet) = wallet(
        columns::SCHEMA,
        &[(1, age(1, &["2009-05-23"])), (2, age(2, &["2010-01-01"]))],
    );
    let r = pq_request(issuers, QUERY);
    assert!(r.is_pq());
    assert_eq!(r.method(), crate::pq::METHOD);
    let plan = r.admit(r.verification_key).unwrap();
    let shape = r.shape().unwrap();
    assert!(shape.pq);
    for (c, expect) in [(&wallet[0], true), (&wallet[1], false)] {
        let rel = Relation::prepare(&r, &plan, c).unwrap();
        assert_eq!(rel.statement.answer, expect);
        assert!(satisfied_pq(rel.clone()));
        let mut flipped = rel.clone();
        flipped.statement.answer = !expect;
        assert!(!satisfied_pq(flipped));
        let mut path = rel.clone();
        path.slots[0].registry_path[3] += Fr::from(1);
        assert!(!satisfied_pq(path));
        let mut index = rel.clone();
        index.slots[0].registry_index ^= 1;
        assert!(!satisfied_pq(index));
        let mut words = rel.clone();
        words.slots[0].key_words[0] += Fr::from(1);
        assert!(!satisfied_pq(words));
        let mut blinder = rel.clone();
        blinder.pq_blinder += Fr::from(1);
        assert!(!satisfied_pq(blinder));
        let mut salt = rel.clone();
        salt.slots[0].salt[1] += Fr::from(1);
        assert!(!satisfied_pq(salt));
    }
}

#[test]
fn registry_admission() {
    let (issuers, _) = wallet(columns::SCHEMA, &[(1, age(1, &["2009-05-23"]))]);
    let r = pq_request(issuers.clone(), QUERY);
    r.admit(r.verification_key).unwrap();
    // A root signed for another method, epoch or by another key is refused.
    let IssuerKey::Registry { key, root } = &issuers[0].key else {
        unreachable!()
    };
    for change in [
        |root: &mut registry::Root| root.epoch += 1,
        |root: &mut registry::Root| root.size += 1,
        |root: &mut registry::Root| root.root += Fr::from(1),
        |root: &mut registry::Root| root.signature[0] ^= 1,
        |root: &mut registry::Root| root.method.push('x'),
    ] {
        let mut bad = root.clone();
        change(&mut bad);
        let mut req = r.clone();
        req.issuers[0].key = IssuerKey::Registry {
            key: key.clone(),
            root: bad,
        };
        assert!(matches!(req.admit(r.verification_key), Err(Error::Issuer)));
    }
    let mut other = r.clone();
    other.issuers[0].key = IssuerKey::Registry {
        key: SigningKey::from_seed([9; 32]).public_key(),
        root: root.clone(),
    };
    assert!(other.admit(r.verification_key).is_err());
    // Registry and Baby Jubjub issuers do not mix.
    let mut mixed = r.clone();
    mixed.issuers.push(issuer(2));
    assert!(mixed.admit(r.verification_key).is_err());
    let mut holder = r.clone();
    holder.checks.holder_binding = Some(vec![]);
    holder.admit(r.verification_key).unwrap();
    // An agreement commitment is a canonical field element.
    let mut agreement = r.clone();
    agreement.input_commitment = Some([1; 32]);
    agreement.admit(r.verification_key).unwrap();
    agreement.input_commitment = Some([0xff; 32]);
    assert!(agreement.admit(r.verification_key).is_err());
}

#[test]
fn registry_agreements_fix_the_dataset() {
    use crate::pq::{prove, verify};
    let (issuers, wallet) = wallet(
        columns::SCHEMA,
        &[(1, age(1, &["2009-05-23"])), (1, age(1, &["2010-01-01"]))],
    );
    let a = Agreement::create_pq(&[&wallet[0]]).unwrap();
    assert_ne!(
        a.commitment,
        Agreement::create_pq(&[&wallet[0]]).unwrap().commitment
    );
    let a = Agreement::restore_pq(a.commitment, *a.opening()).unwrap();
    let mut r = pq_request(issuers, QUERY);
    r.input_commitment = Some(a.commitment);
    let r = keyed(r);
    let agreed = Inputs {
        agreement: Some(&a),
        ..chosen()
    };
    let run = |r: &Request, i: usize, inputs: &Inputs<'_>| {
        prove(
            r,
            &r.domain,
            &wallet,
            inputs,
            |_| Some(vec![i]),
            |_, _| true,
        )
    };
    let e = run(&r, 0, &agreed).unwrap();
    assert_eq!(e.commitment, a.commitment);
    verify(&r, &e).unwrap();
    // The agreed credential cannot be swapped, and the opening is required.
    assert!(run(&r, 1, &agreed).is_err());
    assert!(run(&r, 0, &chosen()).is_err());
    let other = Agreement::create_pq(&[&wallet[0]]).unwrap();
    let other = Inputs {
        agreement: Some(&other),
        ..chosen()
    };
    assert!(run(&r, 0, &other).is_err());
    // A fresh commitment does not answer a request that fixes one.
    let mut free = r.clone();
    free.input_commitment = None;
    let free = keyed(free);
    let fresh = run(&free, 0, &chosen()).unwrap();
    assert!(matches!(verify(&r, &fresh), Err(Error::Commitment)));
    let mut moved = fresh.clone();
    moved.commitment = a.commitment;
    assert!(verify(&r, &moved).is_err());
    // The two agreement kinds do not mix.
    assert!(Agreement::create(&[&wallet[0]]).is_err());
    let classic = Imported::import(&licence(1, &["2009-05-23"], true)).unwrap();
    assert!(Agreement::create_pq(&[&classic]).is_err());
}

#[test]
fn registry_trust_lists_are_pinned_and_readable() {
    use crate::service::StoredRequest;
    let (issuers, wallet) = wallet(
        columns::SCHEMA,
        &[(1, age(1, &["2009-05-23"])), (2, age(2, &["2010-01-01"]))],
    );
    let list = TrustList::pin("https://registry.example/issuers".into(), &issuers).unwrap();
    assert_eq!(list.resolve().unwrap(), issuers);
    let mut r = pq_request(issuers.clone(), QUERY);
    r.trust_list = Some(list.clone());
    let stored = StoredRequest::create_pq(r, [3; 32]).unwrap();
    let local = StoredRequest::read_pinned_pq(stored.bytes(), list.content.clone()).unwrap();
    assert_eq!(local.request(), stored.request());
    assert!(StoredRequest::read_pq(stored.bytes(), issuers).is_err());
    let bytes = local
        .present_pq(
            &local.request().domain.clone(),
            &wallet,
            &chosen(),
            Clock::new(5).slot(),
            |_| Some(vec![1]),
        )
        .unwrap();
    let accepted = stored
        .verify_pq(&bytes, &stored.request().domain, &Once::default())
        .unwrap();
    assert!(!accepted.answer);
    // Any change to a row is caught by the pin or by the root signature.
    let rows: Vec<Vec<String>> = serde_json::from_slice(&list.content).unwrap();
    for (column, value) in [(4, "2"), (4, "01"), (5, "5"), (5, "-4"), (2, "urn:key:9")] {
        let mut rows = rows.clone();
        rows[0][column] = value.into();
        let content = serde_json::to_vec(&rows).unwrap();
        assert!(StoredRequest::read_pinned_pq(stored.bytes(), content.clone()).is_err());
        let repinned = TrustList {
            url: list.url.clone(),
            digest: sha2::Sha256::digest(&content).into(),
            content,
        };
        assert!(repinned.resolve().is_err(), "{column} {value}");
    }
}

fn pq_binding(seed: u8) -> String {
    let pk = registry::holder_multikey(&registry::HolderSecret::from_seed([seed; 32]));
    format!(
        r#"<urn:driver> <https://www.w3.org/2018/credentials#confidenceMethod> _:method .
_:method <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://w3id.org/security#Multikey> .
_:method <https://w3id.org/security#publicKeyMultibase> "{pk}"^^<https://w3id.org/security#multibase> .
"#
    )
}

/// Each holder key encoding is an issuable literal in its own suite only.
#[test]
fn holder_keys_stay_in_their_suite() {
    let hash = age(1, &["2009-05-23"]) + &pq_binding(9);
    let curve = {
        let old = registry::holder_multikey(&registry::HolderSecret::from_seed([9; 32]));
        let new = sparq_merkle_suite::metadata::multikey(&keypair_from_seed(&[9; 32]).public_key())
            .unwrap();
        assert!(hash.contains(&old));
        hash.replace(&old, &new)
    };
    let native = |doc: &str| {
        let key = SigningKey::from_seed([1; 32]);
        registry::issue(
            columns::SCHEMA,
            doc,
            "urn:key:1",
            &key,
            [3; 32],
            Default::default(),
        )
        .is_ok()
    };
    let classic =
        |doc: &str| columns::issue(doc, "urn:key:1", &keypair_from_seed(&[1; 32]), [3; 32]).is_ok();
    assert!(native(&hash) && !native(&curve));
    assert!(classic(&curve) && !classic(&hash));
}

#[test]
fn registry_holder_binding() {
    let doc = age(1, &["2009-05-23"]) + &pq_binding(9);
    let (issuers, wallet) = wallet(columns::SCHEMA, &[(1, doc)]);
    let mut r = pq_request(issuers, QUERY);
    r.checks.holder_binding = Some(vec![]);
    let plan = r.admit(r.verification_key).unwrap();
    let keys = [registry::HolderSecret::from_seed([9; 32])];
    let inputs = Inputs {
        holder_secrets: &keys,
        ..chosen()
    };
    // The discrete-log key list is never searched for this method.
    let classic = [keypair_from_seed(&[9; 32])];
    let classic = Inputs {
        keys: &classic,
        ..chosen()
    };
    assert!(Relation::select(&r, &plan, &[&wallet[0]], &classic).is_err());
    let rel = Relation::select(&r, &plan, &[&wallet[0]], &inputs).unwrap();
    assert_ne!(rel.slots[0].holder_secret, Fr::from(0));
    assert!(satisfied_pq(rel.clone()));
    let mut wrong = rel.clone();
    wrong.slots[0].holder_secret += Fr::from(1);
    assert!(!satisfied_pq(wrong));
    // Without the secret, or with another holder's, there is no selection.
    assert!(Relation::select(&r, &plan, &[&wallet[0]], &chosen()).is_err());
    let other = [registry::HolderSecret::from_seed([8; 32])];
    let other = Inputs {
        holder_secrets: &other,
        ..chosen()
    };
    assert!(Relation::select(&r, &plan, &[&wallet[0]], &other).is_err());
    // An unbound request needs no secret.
    let mut unbound = r.clone();
    unbound.checks.holder_binding = None;
    let plan = unbound.admit(unbound.verification_key).unwrap();
    let rel = Relation::select(&unbound, &plan, &[&wallet[0]], &chosen()).unwrap();
    assert!(satisfied_pq(rel));
}

static PARITY_TEMPLATES: std::sync::Mutex<
    Vec<(
        crate::admission::Shape,
        std::sync::Arc<crate::artifacts::Template>,
    )>,
> = std::sync::Mutex::new(Vec::new());
pub(crate) static PARITY_CHECKS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

fn cached_template(shape: &crate::admission::Shape) -> std::sync::Arc<crate::artifacts::Template> {
    if let Some((_, t)) = PARITY_TEMPLATES
        .lock()
        .unwrap()
        .iter()
        .find(|(s, _)| s.same_template(shape))
    {
        return t.clone();
    }
    let t = std::sync::Arc::new(pq_template(shape).unwrap().1);
    let mut cache = PARITY_TEMPLATES.lock().unwrap();
    if cache.len() == 4 {
        cache.remove(0);
    }
    cache.push((shape.clone(), t.clone()));
    t
}

fn authority_for(method: &str) -> SigningKey {
    SigningKey::from_seed(sha2::Sha256::digest(method.as_bytes()).into())
}

/// With SPARQ_PQ_PARITY set, every Baby Jubjub selection in the test suite is
/// replayed under registry issuers over the same documents. The post-quantum
/// relation must admit, give the same answer and release, and be satisfied.
pub(crate) fn parity(
    req: &Request,
    selected: &[&Imported],
    inputs: &Inputs<'_>,
    classic: &Relation,
) {
    if std::env::var_os("SPARQ_PQ_PARITY").is_none() || inputs.agreement.is_some() {
        return;
    }
    // A fresh thread keeps the replay out of the caller's thread-local
    // counters (native preparations, local template traces).
    std::thread::scope(|s| {
        if let Err(e) = s
            .spawn(|| replay(req, selected, inputs.snapshots, classic))
            .join()
        {
            std::panic::resume_unwind(e);
        }
    });
}

/// The document with each Baby Jubjub holder key replaced by a hash holder key.
fn with_hash_holder(document: &str) -> String {
    let mark = "<https://w3id.org/security#publicKeyMultibase> \"";
    let mut out = String::new();
    let mut rest = document;
    while let Some(at) = rest.find(mark) {
        let (head, tail) = rest.split_at(at + mark.len());
        let (key, tail) = tail.split_once('"').unwrap();
        let secret = registry::HolderSecret::from_seed(sha2::Sha256::digest(key).into());
        out += head;
        out += &registry::holder_multikey(&secret);
        out.push('"');
        rest = tail;
    }
    out + rest
}

fn replay(
    req: &Request,
    selected: &[&Imported],
    snapshots: &[crate::Snapshot],
    classic: &Relation,
) {
    if req.link_key().is_some()
        || req.checks.holder_binding.is_some()
        || req.input_commitment.is_some()
        || req.trust_list.is_some()
        || selected.iter().any(|c| c.source.is_none())
    {
        return;
    }
    // Re-issue each selected document under a registry key per method.
    let mut issued = vec![];
    for c in selected {
        let s = c.source.as_ref().unwrap();
        let sk = authority_for(&s.method);
        let document = with_hash_holder(&s.document);
        let (cred, m) =
            registry::issue(s.schema, &document, &s.method, &sk, s.salt, s.times).unwrap();
        issued.push((cred, m));
    }
    let mut twin = req.clone();
    // Post-quantum proofs are larger; only the envelope bound differs.
    twin.max_bytes = twin.max_bytes.max(1 << 21);
    let mut roots = vec![];
    for k in &mut twin.issuers {
        let sk = authority_for(&k.method);
        let mut leaves: Vec<Fr> = vec![Fr::from(7u64)];
        // Some selections repeat a credential on purpose. A registry lists it once.
        for (c, m) in &issued {
            if c.method == k.method && !leaves.contains(m) {
                leaves.push(*m);
            }
        }
        let reg = Registry::new(leaves).unwrap();
        let root = reg.sign(&sk, &k.method, k.schema, 1);
        k.key = IssuerKey::Registry {
            key: sk.public_key(),
            root: root.clone(),
        };
        roots.push((k.method.clone(), reg, root));
    }
    let wallet: Vec<Imported> = issued
        .iter()
        .map(|(c, m)| {
            let (_, reg, root) = roots
                .iter()
                .find(|(method, ..)| *method == c.method)
                .unwrap();
            Imported::import_registry(c, root, &reg.membership(*m).unwrap()).unwrap()
        })
        .collect();
    let refs: Vec<&Imported> = wallet.iter().collect();
    let plan = twin
        .admit(twin.verification_key)
        .unwrap_or_else(|e| panic!("post-quantum admission {e:?}: {}", req.query));
    let pq_inputs = Inputs {
        snapshots,
        ..chosen()
    };
    let rel = Relation::select(&twin, &plan, &refs, &pq_inputs)
        .unwrap_or_else(|e| panic!("post-quantum selection {e:?}: {}", req.query));
    assert_eq!(
        rel.statement.answer, classic.statement.answer,
        "{}",
        req.query
    );
    assert_eq!(
        format!("{:?}", rel.statement.release.select),
        format!("{:?}", classic.statement.release.select),
        "{}",
        req.query
    );
    assert_eq!(
        rel.statement.release.graph.as_ref().map(|g| g.nquads()),
        classic.statement.release.graph.as_ref().map(|g| g.nquads()),
        "{}",
        req.query
    );
    // Some callers select witnesses that the classic relation must reject
    // (for example outside a validity window): satisfaction must agree.
    let c = cached_template(&classic.statement.shape);
    let expected = c
        .check(&classic.clone().assign_with(c.variables, false).unwrap())
        .is_ok();
    let t = cached_template(&rel.statement.shape);
    let answer = rel.statement.answer;
    let z = rel.assign_with(t.variables, false).unwrap();
    assert_eq!(
        t.check(&z).is_ok(),
        expected,
        "post-quantum satisfaction differs: {}",
        req.query
    );
    PARITY_CHECKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Some(path) = std::env::var_os("SPARQ_PQ_PARITY") {
        use std::io::Write as _;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "{}\t{}", answer, req.query.replace(['\n', '\t'], " "));
        }
    }
}

#[derive(Default)]
struct Once(std::sync::Mutex<bool>);
impl crate::service::AcceptOnce for Once {
    fn accept_once(&self, _: Digest, _: u64, _: u64) -> Result<()> {
        if std::mem::replace(&mut *self.0.lock().unwrap(), true) {
            Err(Error::Replay)
        } else {
            Ok(())
        }
    }
}

fn keyed(mut r: Request) -> Request {
    r.verification_key = crate::pq::verification_key(&r).unwrap();
    r
}

#[test]
fn registry_proofs_verify_and_bind_everything() {
    use crate::pq::{prove, verify};
    let (issuers, wallet) = wallet(
        columns::SCHEMA,
        &[(1, age(1, &["2009-05-23"])), (2, age(2, &["2010-01-01"]))],
    );
    let r = keyed(pq_request(issuers.clone(), QUERY));
    let inputs = chosen();
    let pick = |i: usize| move |_: &Request| Some(vec![i]);
    let yes = prove(&r, &r.domain, &wallet, &inputs, pick(0), |_, _| true).unwrap();
    let no = prove(&r, &r.domain, &wallet, &inputs, pick(1), |_, _| true).unwrap();
    assert!(yes.answer && !no.answer);
    verify(&r, &yes).unwrap();
    verify(&r, &no).unwrap();
    // Fixed length; no observation from the length.
    assert_eq!(yes.proof.len(), no.proof.len());
    // A presented answer, commitment or proof byte cannot change.
    let mut flipped = yes.clone();
    flipped.answer = false;
    assert!(verify(&r, &flipped).is_err());
    let mut swapped = yes.clone();
    swapped.commitment = no.commitment;
    assert!(verify(&r, &swapped).is_err());
    let len = yes.proof.len();
    for offset in [0, 1, 7, 100, len / 3, len / 2, len - 1] {
        let mut bad = yes.clone();
        bad.proof[offset] ^= 1;
        assert!(verify(&r, &bad).is_err(), "byte {offset}");
    }
    let mut short = yes.clone();
    short.proof.pop();
    assert!(verify(&r, &short).is_err());
    let mut long = yes.clone();
    long.proof.push(0);
    assert!(verify(&r, &long).is_err());
    // Proofs are bound to the challenge, domain, window and query.
    for change in [
        |r: &mut Request| r.challenge[0] ^= 1,
        |r: &mut Request| r.domain.push('x'),
        |r: &mut Request| r.until += 1,
        |r: &mut Request| r.digest[0] ^= 1,
        |r: &mut Request| r.max_bytes -= 1,
    ] {
        let mut other = r.clone();
        change(&mut other);
        assert!(verify(&other, &yes).is_err());
    }
    let mut later = r.clone();
    later.query = later.query.replace("2009-05-23", "2009-05-24");
    let later = keyed(later);
    assert!(verify(&later, &yes).is_err());
    // A verifier that lists only the other issuer rejects; so does one that
    // lists a different root of the same issuer.
    let only_two = keyed(pq_request(vec![issuers[1].clone()], QUERY));
    assert!(verify(&only_two, &yes).is_err());
    assert!(prove(&only_two, &r.domain, &wallet, &inputs, pick(0), |_, _| true).is_err());
    let a = Authority::new(1);
    let (_, m) = a.issue(columns::SCHEMA, &age(1, &["2009-05-23"]), 1);
    let fresh = Registry::new(vec![m, Fr::from(5u64)]).unwrap();
    let mut moved = issuers.clone();
    moved[0] = a.issuer(
        columns::SCHEMA,
        fresh.sign(&a.secret, &a.method, columns::SCHEMA, 2),
    );
    let moved = keyed(pq_request(moved, QUERY));
    assert!(verify(&moved, &yes).is_err());
    // Origin and consent are enforced before release.
    assert!(prove(
        &r,
        "https://other.example",
        &wallet,
        &inputs,
        pick(0),
        |_, _| true
    )
    .is_err());
    assert!(prove(&r, &r.domain, &wallet, &inputs, pick(0), |_, _| false).is_err());
    // A holder that chose no anonymity floor presents nothing. A chosen floor
    // applies to every listed root.
    let unset = Inputs::default();
    assert!(prove(&r, &r.domain, &wallet, &unset, pick(0), |_, _| true).is_err());
    let floor = Inputs {
        min_registry: 5,
        ..chosen()
    };
    assert!(prove(&r, &r.domain, &wallet, &floor, pick(0), |_, _| true).is_err());
    let floor = Inputs {
        min_registry: 4,
        ..chosen()
    };
    prove(&r, &r.domain, &wallet, &floor, pick(0), |_, _| true).unwrap();
    // A Groth16 key digest is not a post-quantum key.
    let mut wrong_key = r.clone();
    wrong_key.verification_key = [1; 32];
    assert!(verify(&wrong_key, &yes).is_err());
    // No Groth16 verifier key admits a post-quantum request.
    let v = crate::Setup::generate().unwrap().verifier().unwrap();
    assert!(matches!(
        crate::service::StoredRequest::create(r.clone(), &v, [3; 32]),
        Err(Error::Plan)
    ));
}

#[test]
fn registry_requests_hold_sixteen_issuers() {
    use crate::service::StoredRequest;
    let docs: Vec<_> = (1..=16).map(|i| (i, age(i, &["2009-05-23"]))).collect();
    let (issuers, _) = wallet(columns::SCHEMA, &docs);
    let stored = StoredRequest::create_pq(pq_request(issuers.clone(), QUERY), [3; 32]).unwrap();
    assert!(stored.bytes().len() > 1 << 16);
    let local = StoredRequest::read_pq(stored.bytes(), issuers.clone()).unwrap();
    assert_eq!(local.request(), stored.request());
    let list = TrustList::pin("https://registry.example/issuers".into(), &issuers).unwrap();
    assert_eq!(list.resolve().unwrap(), issuers);
}

#[test]
fn registry_presentation_service() {
    use crate::service::StoredRequest;
    let (issuers, wallet) = wallet(columns::SCHEMA, &[(1, age(1, &["2009-05-23"]))]);
    let stored = StoredRequest::create_pq(pq_request(issuers.clone(), QUERY), [3; 32]).unwrap();
    StoredRequest::check_profile(stored.bytes()).unwrap();
    // The signed root's members sit on the issuer's key object.
    let doc: serde_json::Value = serde_json::from_slice(stored.bytes()).unwrap();
    let key = &doc["trustedIssuers"][0]["verificationMethod"][0];
    assert_eq!(key["registrySize"], 4);
    assert!(key["registryEpoch"].is_u64());
    assert!(key["registryRoot"].is_string() && key["registrySignature"].is_string());
    let local = StoredRequest::read_pq(stored.bytes(), issuers.clone()).unwrap();
    assert_eq!(local.request(), stored.request());
    let mut tampered = stored.bytes().to_vec();
    let at = tampered.len() / 2;
    tampered[at] ^= 1;
    assert!(StoredRequest::read_pq(&tampered, issuers.clone()).is_err());
    let clock = Clock::new(5);
    let bytes = local
        .present_pq(
            &local.request().domain.clone(),
            &wallet,
            &chosen(),
            clock.slot(),
            |_| Some(vec![0]),
        )
        .unwrap();
    let store = Once::default();
    let accepted = stored
        .verify_pq(&bytes, &stored.request().domain, &store)
        .unwrap();
    assert!(accepted.answer);
    assert!(matches!(
        stored.verify_pq(&bytes, &stored.request().domain, &store),
        Err(Error::Replay)
    ));
    let mut bad = bytes.clone();
    let at = bad.len() - 40;
    bad[at] ^= 1;
    assert!(stored
        .verify_pq(&bad, &stored.request().domain, &Once::default())
        .is_err());
}

/// Holder ms, verifier ms and proof bytes per shape, with SPARQ_PQ_BENCH set.
#[test]
#[ignore]
fn registry_bench() {
    use std::time::Instant;
    if std::env::var_os("SPARQ_PQ_BENCH").is_none() {
        return;
    }
    type Case = (&'static str, u64, Vec<(u8, String)>, String, u8);
    let cases: Vec<Case> = vec![
        (
            "age-ask",
            columns::SCHEMA,
            vec![(1, age(1, &["2009-05-23"]))],
            QUERY.into(),
            1,
        ),
        (
            "age-ask-4",
            columns::SCHEMA,
            (1..=4).map(|i| (i, age(i, &["2010-01-01"]))).collect(),
            QUERY.into(),
            4,
        ),
        (
            "wide-ask",
            columns::WIDE_SCHEMA,
            vec![(1, age(1, &["2009-05-23"]))],
            QUERY.into(),
            1,
        ),
    ];
    for (name, schema, docs, query, slots) in cases {
        let (issuers, wallet) = wallet(schema, &docs);
        let mut r = pq_request(issuers, &query);
        r.max_credentials = slots;
        let t = Instant::now();
        let r = keyed(r);
        let compile = t.elapsed();
        let all: Vec<usize> = (0..wallet.len()).collect();
        let mut prove_ms = vec![];
        let mut verify_ms = vec![];
        let mut bytes = 0;
        for _ in 0..5 {
            let t = Instant::now();
            let e = crate::pq::prove(
                &r,
                &r.domain,
                &wallet,
                &chosen(),
                |_| Some(all.clone()),
                |_, _| true,
            )
            .unwrap();
            prove_ms.push(t.elapsed().as_secs_f64() * 1e3);
            let t = Instant::now();
            crate::pq::verify(&r, &e).unwrap();
            verify_ms.push(t.elapsed().as_secs_f64() * 1e3);
            bytes = e.proof.len();
        }
        prove_ms.sort_by(f64::total_cmp);
        verify_ms.sort_by(f64::total_cmp);
        let (_, t) = pq_template(&r.shape().unwrap()).unwrap();
        println!(
            "PQBENCH\t{name}\trows={}\tvars={}\tcompile_ms={:.0}\tprove_ms={:.1}\tverify_ms={:.1}\tproof_bytes={bytes}",
            t.matrices[0].len(),
            t.variables,
            compile.as_secs_f64() * 1e3,
            prove_ms[2],
            verify_ms[2]
        );
        classic_bench(name, schema, &docs, &query, slots);
    }
}

/// The same documents and query under the Groth16 method, for comparison.
fn classic_bench(name: &str, schema: u64, docs: &[(u8, String)], query: &str, slots: u8) {
    use std::time::Instant;
    let mut r = request([1; 32]);
    r.query = query.into();
    r.max_credentials = slots;
    r.issuers = docs
        .iter()
        .map(|(i, _)| Issuer {
            schema,
            ..issuer(*i)
        })
        .collect();
    let wallet: Vec<_> = docs
        .iter()
        .map(|(i, text)| {
            let key = keypair_from_seed(&[*i; 32]);
            let method = issuer(*i).method;
            let c = columns::issue_for(schema, text, &method, &key, [5; 32], Default::default());
            Imported::import(&c.unwrap()).unwrap()
        })
        .collect();
    let t = Instant::now();
    let setup = crate::Setup::generate_for(&r).unwrap();
    let setup_ms = t.elapsed().as_secs_f64() * 1e3;
    let verifier = setup.verifier().unwrap();
    r.verification_key = verifier.digest();
    let t = Instant::now();
    let holder = HolderCache::default()
        .prefetch(verifier.digest(), &setup.encode())
        .unwrap();
    let prefetch_ms = t.elapsed().as_secs_f64() * 1e3;
    let all: Vec<usize> = (0..wallet.len()).collect();
    let (mut prove_ms, mut verify_ms) = (vec![], vec![]);
    let mut bytes = 0;
    for _ in 0..5 {
        let t = Instant::now();
        let select = |_: &Request| Some(all.clone());
        let e = holder
            .prove_many(
                &r,
                &r.domain,
                &wallet,
                &Inputs::default(),
                select,
                |_, _| true,
            )
            .unwrap();
        prove_ms.push(t.elapsed().as_secs_f64() * 1e3);
        let t = Instant::now();
        verifier.verify(&r, &e).unwrap();
        verify_ms.push(t.elapsed().as_secs_f64() * 1e3);
        bytes = e.proof.len();
    }
    prove_ms.sort_by(f64::total_cmp);
    verify_ms.sort_by(f64::total_cmp);
    println!(
        "G16BENCH\t{name}\tsetup_ms={setup_ms:.0}\tsetup_bytes={}\tprefetch_ms={prefetch_ms:.0}\tprove_ms={:.1}\tverify_ms={:.1}\tproof_bytes={bytes}",
        setup.encode().len(),
        prove_ms[2],
        verify_ms[2]
    );
}

#[test]
fn registry_requests_are_sized_before_expansion() {
    use crate::service::StoredRequest;
    let (issuers, _) = wallet(columns::SCHEMA, &[(1, age(1, &["2009-05-23"]))]);
    // The reported size is the least that a request can carry.
    let mut r = pq_request(issuers.clone(), QUERY);
    r.max_bytes = r.explain().encoded_bytes as u32;
    StoredRequest::create_pq(r.clone(), [3; 32]).unwrap();
    // No Groth16 setup exists for this method.
    assert!(matches!(crate::Setup::generate_for(&r), Err(Error::Plan)));
    r.max_bytes -= 1;
    assert!(StoredRequest::create_pq(r, [3; 32]).is_err());
    // An oversized circuit is refused from its dimensions, and says so.
    let mut large = pq_request(
        issuers,
        "PREFIX : <urn:payments:> ASK { ?a :amount ?b . ?c :amount ?d FILTER(?b < ?d && ?a != ?c) }",
    );
    large.max_credentials = 4;
    let report = large.explain();
    assert!(
        report
            .first_failure
            .as_ref()
            .is_some_and(|f| f.starts_with("circuit bytes")),
        "{:?}",
        report.first_failure
    );
    assert!(matches!(
        crate::pq::verification_key(&large),
        Err(Error::Capacity)
    ));
}
