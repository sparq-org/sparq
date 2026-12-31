use super::*;
use crate::{artifacts::pq_template, relation::Slot};
use columns::registry::{self, Registry, SigningKey};
use sha2::Digest as _;

mod checks;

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

pub(crate) fn satisfied_pq(r: Relation) -> bool {
    let (_, t) = pq_template(&r.statement.shape).unwrap();
    let z = r.assign_with(t.variables, false).unwrap();
    t.check(&z).is_ok()
}

fn amount(i: u8) -> String {
    format!("{}<urn:s{i}> <urn:payments:amount> \"{i}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n", age(i, &["2009-05-23"]))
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
        path.slots[0].registry_path[3][1] += Fr::from(1);
        assert!(!satisfied_pq(path));
        let mut index = rel.clone();
        index.slots[0].registry_index ^= 1;
        assert!(!satisfied_pq(index));
        let mut words = rel.clone();
        words.slots[0].authorization[2] += Fr::from(1);
        assert!(!satisfied_pq(words));
        let mut blinder = rel.clone();
        blinder.pq_blinder += Fr::from(1);
        assert!(!satisfied_pq(blinder));
        let mut salt = rel.clone();
        salt.slots[0].salt[1] += Fr::from(1);
        assert!(!satisfied_pq(salt));
    }
}

// A question about issuers ignores the dates, also the first one there is,
// which meets the bound that such a question leaves unused.
#[test]
fn registry_issuer_questions_ignore_dates() {
    let dates = ["2009-05-23", "0001-01-01"];
    let (issuers, wallet) = wallet(columns::SCHEMA, &dates.map(|d| (1, age(1, &[d]))));
    let verified = crate::admission::VERIFIED;
    let query = format!(
        "ASK {{ GRAPH <{}> {{ ?g <{verified}> <urn:authority:1> }} }}",
        crate::admission::ISSUERS
    );
    let r = pq_request(issuers, &query);
    let plan = r.admit(r.verification_key).unwrap();
    for c in &wallet {
        let mut rel = Relation::prepare(&r, &plan, c).unwrap();
        assert!(rel.statement.answer && satisfied_pq(rel.clone()));
        rel.statement.answer = false;
        assert!(!satisfied_pq(rel));
    }
}

// Each signed word of a slot is bound, whether or not the query reads it.
#[test]
fn registry_words_are_bound() {
    let (issuers, wallet) = wallet(
        columns::SCHEMA,
        &[(1, age(1, &["2009-05-23"])), (2, age(2, &["2009-05-23"]))],
    );
    for (query, slots) in [
        (QUERY, 1),
        (QUERY, 2),
        ("ASK { ?s <urn:payments:amount> ?v }", 1),
        ("SELECT ?p { ?s ?p ?v }", 2),
    ] {
        let mut r = pq_request(issuers.clone(), query);
        r.max_credentials = slots;
        r.max_results = 256;
        let plan = r.admit(r.verification_key).unwrap();
        let rel = Relation::prepare(&r, &plan, &wallet[0]).unwrap();
        let (_, t) = pq_template(&rel.statement.shape).unwrap();
        let valid = |r: Relation| {
            let z = r.assign_with(t.variables, false);
            z.is_ok_and(|z| t.check(&z).is_ok())
        };
        assert!(valid(rel.clone()), "{query}");
        let changes: &[fn(&mut Slot)] = &[
            |s| s.salt[0] += Fr::from(1),
            |s| s.header[1] += Fr::from(1),
            |s| s.count += 1,
            |s| s.graph[0] += Fr::from(1),
            |s| s.holder[0] += Fr::from(1),
            |s| s.status_digest += Fr::from(1),
            |s| s.subject_date += 1,
            |s| s.times[2] += Fr::from(1),
            |s| s.times[1] = columns::time_code(Some(1_800_000_000)),
            |s| s.table.roots[10] += Fr::from(1),
            |s| s.table.roots[4] += Fr::from(1),
            |s| s.registry_path[0][0] += Fr::from(1),
            |s| s.registry_path[9][2] += Fr::from(1),
            |s| s.authorization[2] += Fr::from(1),
            |s| s.authorization[7] += Fr::from(1),
            |s| s.index = 1,
            |s| s.index = 16,
            |s| s.selected = false,
        ];
        for (i, change) in changes.iter().enumerate() {
            let mut wrong = rel.clone();
            change(&mut wrong.slots[0]);
            assert!(!valid(wrong), "{query} {i}");
        }
        // The padding after the last issuer names the first one again.
        let mut padded = rel.clone();
        padded.slots[0].index = 15;
        assert!(valid(padded), "{query}");
    }
}

// Rows other than the signed ones are refused in a used slot, and any row in
// an unused one, for whole pages and for lookups in a directory.
#[test]
fn registry_tables_are_bound() {
    use columns::table::PAGES;
    let five = "\"5\"^^<http://www.w3.org/2001/XMLSchema#integer>";
    let doc =
        |s: &str| age(1, &["2009-05-23"]) + &format!("<urn:{s}> <urn:payments:amount> {five} .\n");
    let amounts = PAGES.iter().position(|(p, _)| *p == "urn:payments:amount");
    let amounts = amounts.unwrap();
    // Signed subject keys order the subjects of one credential only.
    let first = "SELECT ?s { ?s :amount ?v } ORDER BY ?s LIMIT 1";
    let least = "SELECT ?v { ?s :amount ?v } ORDER BY ?v LIMIT 1";
    let lookup = "SELECT ?v { <urn:a> !:returned ?v }";
    for (schema, slots, query, page) in [
        (columns::SCHEMA, 2, "SELECT ?s { ?s :amount ?v }", amounts),
        (columns::SCHEMA, 2, "SELECT ?v { <urn:a> ?p ?v }", 0),
        (columns::INDEXED_SCHEMA, 2, lookup, PAGES.len()),
        (columns::NUMERIC_SCHEMA, 2, least, amounts),
        (columns::NUMERIC_SCHEMA, 1, first, amounts),
    ] {
        let (issuers, wallet) = wallet(schema, &[(1, doc("a")), (1, doc("b"))]);
        let mut r = pq_request(issuers, &format!("PREFIX : <urn:payments:> {query}"));
        r.max_credentials = slots;
        r.max_results = 256;
        let plan = r.admit(r.verification_key).unwrap();
        let [rel, other] = [0, 1].map(|i| Relation::prepare(&r, &plan, &wallet[i]).unwrap());
        assert!(satisfied_pq(rel.clone()) && satisfied_pq(other.clone()));
        // The table of another credential under the roots of the used slot,
        // and that of the used slot in the unused one.
        for (slot, other) in [&other, &rel]
            .map(|r| &r.slots[0].table)
            .into_iter()
            .enumerate()
            .take(slots.into())
        {
            let mut wrong = rel.clone();
            let table = &mut wrong.slots[slot].table;
            if let Some(code) = page.checked_sub(PAGES.len()) {
                let own = table.directories[code % 2].root;
                table.directories[code % 2] = other.directories[code % 2].clone();
                table.directories[code % 2].root = own;
            } else {
                table.pages[page] = other.pages[page].clone();
                table.subject_keys[page] = other.subject_keys[page].clone();
            }
            assert!(!satisfied_pq(wrong), "{query} {slot}");
        }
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
    // A linkable or a joint proof has no registry issuers.
    let wrong = crate::admission::Shape {
        linkable: true,
        ..r.shape().unwrap()
    };
    assert!(matches!(wrong.check(), Err(Error::Capacity)));
    // Signed status names a list for each issuer.
    let mut listed = r.clone();
    listed.checks.signed_status = Some(crate::SignedStatus {
        max_age_seconds: 1,
        lists: vec![],
    });
    let mut conditioned = r.clone();
    conditioned.checks.conditions = vec![crate::Condition::ShortText];
    // A request names exactly the conditions that its query needs.
    let two = |schema| {
        let docs = [(1, amount(1)), (2, amount(2))];
        let mut r = pq_request(wallet(schema, &docs).0, "");
        r.max_credentials = 2;
        r
    };
    let mut unnamed = two(columns::NUMERIC_SCHEMA);
    unnamed.query =
        "PREFIX : <urn:payments:> SELECT ?s { ?s :amount ?x } ORDER BY ?s LIMIT 1".into();
    let need = |r: &Request| {
        crate::Plan::explain(&r.query, 2, 1, r.schema())
            .conditions
            .to_vec()
    };
    assert_eq!(need(&unnamed), [crate::Condition::ShortIri]);
    let mut named = unnamed.clone();
    named.checks.conditions = need(&unnamed);
    named.admit(r.verification_key).unwrap();
    let mut total = two(columns::NUMERIC_SCHEMA);
    total.query = "PREFIX : <urn:payments:> \
         ASK { { SELECT (SUM(?x) AS ?t) { ?s :p ?x } } FILTER(BOUND(?t)) }"
        .into();
    assert_eq!(need(&total), [crate::Condition::TotalRange]);
    let mut bounded = total.clone();
    bounded.checks.conditions = need(&total);
    bounded.admit(r.verification_key).unwrap();
    let mut dates = two(columns::NUMERIC_SCHEMA);
    dates.query = "ASK { ?s <https://schema.org/birthDate> ?d }".into();
    assert_eq!(need(&dates), [crate::Condition::FewRows]);
    assert_eq!(dates.admit(r.verification_key).err(), None);
    dates.checks.conditions = need(&dates);
    for bad in [listed, conditioned, unnamed, total, dates] {
        assert!(bad.admit(r.verification_key).is_err());
        assert!(bad.explain().first_failure.is_some());
        assert!(crate::pq::prove(
            &bad,
            &bad.domain,
            &[],
            &Inputs::default(),
            |_| panic!("selected"),
            |_, _| true
        )
        .is_err());
    }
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

// Each used slot holds another credential, and the key of every holder is proved.
#[test]
fn registry_slots_hold_other_credentials_and_prove_their_holders() {
    let doc = |s: &str, seed| {
        age(1, &["2009-05-23"]) + &pq_binding(seed) + &format!("<urn:{s}> <urn:p> <urn:o> .\n")
    };
    let docs = [(1, doc("a", 9)), (1, doc("b", 8)), (1, doc("c", 9))];
    let (issuers, wallet) = wallet(columns::SCHEMA, &docs);
    let mut r = pq_request(issuers, QUERY);
    r.max_credentials = 2;
    r.checks.holder_binding = Some(vec![]);
    let plan = r.admit(r.verification_key).unwrap();
    let keys = [9, 8].map(|seed| registry::HolderSecret::from_seed([seed; 32]));
    let inputs = Inputs {
        holder_secrets: &keys,
        ..chosen()
    };
    let select =
        |pair: [usize; 2]| Relation::select(&r, &plan, &pair.map(|i| &wallet[i]), &inputs).unwrap();
    for (pair, holders) in [([0, 1], 2), ([0, 2], 1)] {
        let rel = select(pair);
        assert!(satisfied_pq(rel.clone()));
        for i in 0..2 {
            let mut wrong = rel.clone();
            wrong.slots[i].holder_secret += Fr::from(1);
            assert_eq!(satisfied_pq(wrong), i >= holders, "{pair:?} {i}");
        }
    }
    // A prover without the native rule can put one credential into both slots.
    let rel = select([0, 2]);
    let messages = [0, 2].map(|i| wallet[i].message());
    let secret = rel.slots[0].holder_secret;
    let satisfied = |pair: [usize; 2]| {
        let mut rel = rel.clone();
        rel.slots = pair.map(|i| rel.slots[i].clone()).to_vec();
        rel.slots[0].holder_secret = secret;
        let digest = crate::pq::dataset(&pair.map(|i| messages[i]));
        rel.statement.pq_commitment = crate::pq::commit(digest, rel.pq_blinder);
        satisfied_pq(rel)
    };
    assert!(satisfied([0, 1]) && satisfied([1, 0]));
    assert!(!satisfied([0, 0]) && !satisfied([1, 1]));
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
    let keys: Vec<_> = inputs.keys.iter().map(hash_holder).collect();
    // A fresh thread keeps the replay out of the caller's thread-local
    // counters (native preparations, local template traces).
    std::thread::scope(|s| {
        if let Err(e) = s
            .spawn(|| replay(req, selected, inputs.snapshots, &keys, classic))
            .join()
        {
            std::panic::resume_unwind(e);
        }
    });
}

/// The registry secret that stands for a Baby Jubjub holder key.
fn hash_holder(key: &sparq_zk::sig::SecretKey) -> registry::HolderSecret {
    let key = sparq_merkle_suite::metadata::multikey(&key.public_key()).unwrap();
    registry::HolderSecret::from_seed(sha2::Sha256::digest(key).into())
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
    holder_secrets: &[registry::HolderSecret],
    classic: &Relation,
) {
    if req.link_key().is_some()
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
        let made = registry::issue(s.schema, &document, &s.method, &sk, s.salt, s.times);
        // This suite signs no instant some 8900 years or more from 1970.
        let far = |t: i64| t <= -(1 << 48) || t >= (1 << 48) - 1;
        let times = [s.times.created, s.times.expires];
        if times.into_iter().flatten().any(far) {
            assert!(made.is_err());
            return;
        }
        let (cred, mut m) = made.unwrap();
        let mut forged = None;
        if s.forged {
            // The issuer signs the edited table instead. Import the regular
            // credential from a registry of its own and exchange its rows.
            let own = Registry::new(vec![m]).unwrap();
            let root = own.sign(&sk, &s.method, s.schema, 1);
            let path = own.membership(m).unwrap();
            let mut twin = Imported::import_registry(&cred, &root, &path).unwrap();
            let Some(message) = twin.graft(c, &s.salt) else {
                return;
            };
            m = message;
            forged = Some(twin);
        }
        issued.push((cred, m, forged));
    }
    let mut twin = req.clone();
    // Post-quantum proofs are larger; only the envelope bound differs.
    twin.max_bytes = twin.max_bytes.max(1 << 21);
    let mut roots = vec![];
    for k in &mut twin.issuers {
        let sk = authority_for(&k.method);
        let mut leaves: Vec<Fr> = vec![Fr::from(7u64)];
        // Some selections repeat a credential on purpose. A registry lists it once.
        for (c, m, _) in &issued {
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
        roots.push((k.method.clone(), reg, root, k.key.clone()));
    }
    let wallet: Vec<Imported> = issued
        .iter()
        .map(|(c, m, forged)| {
            let (_, reg, root, key) = roots
                .iter()
                .find(|(method, ..)| *method == c.method)
                .unwrap();
            if let Some(mut c) = forged.clone() {
                c.enlist(reg, key);
                return c;
            }
            Imported::import_registry(c, root, &reg.membership(*m).unwrap()).unwrap()
        })
        .collect();
    let refs: Vec<&Imported> = wallet.iter().collect();
    // The issuers sign the same lists.
    if let Some(policy) = &mut twin.checks.signed_status {
        for list in &mut policy.lists {
            let by = &twin.issuers[list.issuer];
            list.snapshot = list.snapshot.signed_by(by, &authority_for(&by.method));
        }
    }
    // Only the size of a circuit decides on few rows, and the methods differ
    // in that.
    if let Err(Error::NeededConditions(own)) = twin.admit(twin.verification_key) {
        let rest = |list: &[crate::Condition]| {
            let mut list = list.to_vec();
            list.retain(|c| *c != crate::Condition::FewRows);
            list
        };
        assert_eq!(rest(&own.to_vec()), rest(&req.checks.conditions));
        twin.checks.conditions = own.to_vec();
    }
    let plan = twin
        .admit(twin.verification_key)
        .unwrap_or_else(|e| panic!("post-quantum admission {e:?}: {}", req.query));
    // The holder has chosen this use for the classic pseudonym.
    let index = ark_ff::PrimeField::into_bigint(classic.pseudonym.index).0[0] as u8;
    let choose = move |_: &str, _: &crate::Pseudonym| Some(index);
    let pq_inputs = Inputs {
        snapshots,
        holder_secrets,
        choose_use: twin.checks.pseudonym.is_some().then_some(&choose),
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
    let mut extra = yes.clone();
    extra.pseudonym = Some([0; 32]);
    assert!(matches!(verify(&r, &extra), Err(Error::Encoding)));
    // No table and no graph can stand beside the answer of a plain question.
    let mut table = yes.clone();
    table.select = Some(crate::Select {
        variables: vec!["x".into()],
        rows: vec![vec![None]],
    });
    let mut graph = yes.clone();
    graph.graph = crate::Construct::from_nquads("<urn:a> <urn:b> <urn:c> .\n").ok();
    assert!(graph.graph.is_some());
    for more in [table, graph] {
        assert_eq!(verify(&r, &more), Err(Error::Encoding));
    }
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
fn registry_releases_are_bounded_and_have_a_public_tail() {
    use crate::pq::{prove, verify};
    let extra = "<urn:x> <https://schema.org/name> \"Zoë\" .\n";
    let (issuers, wallet) = wallet(columns::SCHEMA, &[(1, age(1, &[]) + extra)]);
    let q = "PREFIX schema: <https://schema.org/> \
             SELECT ?v (UCASE(?v) AS ?out) { ?s schema:name ?v }";
    let mut r = pq_request(issuers.clone(), q);
    r.max_results = 4;
    let r = keyed(r);
    assert!(r.explain().public_tail);
    let run = |r: &Request| {
        prove(
            r,
            &r.domain,
            &wallet,
            &chosen(),
            |_| Some(vec![0]),
            |_, _| true,
        )
    };
    let good = run(&r).unwrap();
    verify(&r, &good).unwrap();
    let rows = good.select.clone().unwrap().rows;
    assert_eq!(rows.len(), 2);
    let word = |s: &str| Some(oxrdf::Literal::new_simple_literal(s).into());
    let zoe = rows.iter().position(|r| r[0] == word("Zoë")).unwrap();
    assert_eq!(rows[zoe][1], word("ZOË"));
    // Neither a computed cell nor a proven one can change, and no row can go.
    type Rows = Vec<Vec<Option<oxrdf::Term>>>;
    let changes: [fn(&mut Rows, usize); 4] = [
        |rows, i| rows[i][1] = rows[i][0].clone(),
        |rows, i| rows[i][0] = rows[i][1].clone(),
        |rows, i| rows[i] = rows[1 - i].clone(),
        |rows, i| drop(rows.remove(i)),
    ];
    for change in changes {
        let mut bad = good.clone();
        change(&mut bad.select.as_mut().unwrap().rows, zoe);
        assert!(verify(&r, &bad).is_err());
    }
    // The holder learns that the answer is too long. The service does not say.
    let mut small = pq_request(issuers.clone(), q);
    small.max_results = 1;
    assert!(matches!(
        run(&keyed(small.clone())),
        Err(Error::TooManyRows)
    ));
    let stored = crate::service::StoredRequest::create_pq(small, [3; 32]).unwrap();
    let local = crate::service::StoredRequest::read_pq(stored.bytes(), issuers).unwrap();
    let clock = Clock::new(5);
    let origin = local.request().domain.clone();
    let reply = local.present_pq(&origin, &wallet, &chosen(), clock.slot(), |_| Some(vec![0]));
    assert!(matches!(reply, Err(Error::Refused)));
    // Nor does the service wrap evidence as a joint answer.
    assert!(matches!(stored.present_joint(&good), Err(Error::Key)));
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
    // Another process of the same verifier restores its own saved request.
    let restored = StoredRequest::restore_pq(stored.bytes(), issuers.clone(), [3; 32]).unwrap();
    assert_eq!(restored.bytes(), stored.bytes());
    let domain = &restored.request().domain;
    let accepted = restored
        .verify_pq(&bytes, domain, &Once::default())
        .unwrap();
    assert!(accepted.answer);
    assert_eq!(accepted.session, [3; 32]);
    assert!(matches!(
        restored.verify_pq(&bytes, domain, &store),
        Err(Error::Replay)
    ));
    assert!(StoredRequest::restore_pq(&tampered, issuers.clone(), [3; 32]).is_err());
    // Reading stays holder-side: it carries no session, so it cannot accept.
    assert!(matches!(
        local.verify_pq(&bytes, domain, &Once::default()),
        Err(Error::InvalidRequest)
    ));
    // Different issuers do not reproduce the saved request.
    let mut other = issuers;
    other[0].iri = "urn:authority:9".into();
    assert!(StoredRequest::restore_pq(stored.bytes(), other, [3; 32]).is_err());
}

#[test]
fn restored_requests_are_post_quantum_and_exact() {
    use crate::service::StoredRequest;
    let (issuers, _) = wallet(columns::SCHEMA, &[(1, age(1, &["2009-05-23"]))]);
    let list = TrustList::pin("https://registry.example/issuers".into(), &issuers).unwrap();
    let mut r = pq_request(issuers.clone(), QUERY);
    r.trust_list = Some(list.clone());
    let stored = StoredRequest::create_pq(r, [3; 32]).unwrap();
    let restored =
        StoredRequest::restore_pinned_pq(stored.bytes(), list.content.clone(), [3; 32]).unwrap();
    assert_eq!(restored.request(), stored.request());
    // The pinned form needs the pinned content, and the listed form the issuers.
    assert!(StoredRequest::restore_pq(stored.bytes(), issuers, [3; 32]).is_err());
    let (rotated, _) = wallet(columns::SCHEMA, &[(2, age(2, &["2009-05-23"]))]);
    let other = TrustList::pin(list.url, &rotated).unwrap();
    assert!(StoredRequest::restore_pinned_pq(stored.bytes(), other.content, [3; 32]).is_err());
}

/// Holder ms, verifier ms and proof bytes per shape, with SPARQ_PQ_BENCH set.
#[test]
fn registry_bench() {
    use std::time::Instant;
    if std::env::var_os("SPARQ_PQ_BENCH").is_none() {
        return;
    }
    type Case = (&'static str, u64, Vec<(u8, String)>, String, u8);
    let payments = |name: &'static str, query: &str| -> Case {
        let mut facts = age(1, &["2009-05-23"]);
        for (i, amount) in [5, 50, 500].into_iter().enumerate() {
            facts += &format!("<urn:p{i}> <urn:payments:amount> \"{amount}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n<urn:p{i}> <urn:payments:payee> <urn:q{i}> .\n<urn:p{i}> <urn:payments:category> <urn:c{i}> .\n");
        }
        facts += "<urn:p0> <urn:payments:flag> <urn:f> .\n";
        let query = format!("PREFIX : <urn:payments:> {query}");
        (name, columns::SCHEMA, vec![(1, facts)], query, 1)
    };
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
        payments("join", "ASK { ?a :amount ?b . ?a :payee ?d }"),
        payments("count", "SELECT (COUNT(*) AS ?n) { ?s :amount ?v }"),
        payments(
            "filter",
            "SELECT ?a { ?a :amount ?b . ?a :category ?c FILTER(?b < 100) }",
        ),
        payments(
            "not-exists",
            "SELECT ?a { ?a :amount ?b FILTER NOT EXISTS { ?a :flag ?f } }",
        ),
    ];
    for (name, schema, docs, query, slots) in cases {
        let (issuers, wallet) = wallet(schema, &docs);
        let mut r = pq_request(issuers, &query);
        r.max_credentials = slots;
        if query.contains("SELECT") {
            r.max_results = 256;
        }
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
    r.max_bytes = 1 << 20;
    if query.contains("SELECT") {
        r.max_results = 256;
    }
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
        "PREFIX : <urn:payments:> ASK { ?a :amount ?b . ?c :amount ?d
            FILTER(?b < ?d && ?a != ?c && ?b < 100) }",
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

#[test]
fn pq_sizes() {
    if std::env::var_os("SPARQ_PQ_BENCH").is_none() {
        return;
    }
    use sparq_whir::{Circuit, Key, Params, Rewrite};
    let p = "PREFIX : <urn:payments:> ";
    let ask = |s: &str| format!("{p}ASK {{ {s} }}");
    let q = |s: &str| format!("{p}SELECT {s}");
    let (small, wide, numeric) = (
        columns::SCHEMA,
        columns::WIDE_SCHEMA,
        columns::NUMERIC_SCHEMA,
    );
    let negated = "?a :amount ?b . ?a :payee ?d FILTER NOT EXISTS { ?a :flag ?f }";
    let not_exists = "?a { ?a :amount ?b FILTER NOT EXISTS { ?a :flag ?f } }";
    let cases: Vec<(&str, u64, String, u8)> = vec![
        ("age", small, QUERY.into(), 1),
        ("age-4", small, QUERY.into(), 4),
        ("age-wide", wide, QUERY.into(), 1),
        ("join", small, ask("?a :amount ?b . ?a :payee ?d"), 1),
        ("join-2", small, ask("?a :amount ?b . ?a :payee ?d"), 2),
        (
            "join-select",
            small,
            q("?a ?d { ?a :amount ?b . ?a :category ?d }"),
            1,
        ),
        (
            "join-select-2",
            small,
            q("?a ?d { ?a :amount ?b . ?a :category ?d }"),
            2,
        ),
        ("join-wide", wide, ask("?a :amount ?b . ?a :payee ?d"), 1),
        ("not-exists", small, q(not_exists), 1),
        ("not-exists-2", small, q(not_exists), 2),
        ("join-neg-2", small, ask(negated), 2),
        (
            "filter",
            small,
            q("?a { ?a :amount ?b . ?a :category ?c FILTER(?b < 100) }"),
            1,
        ),
        (
            "optional",
            small,
            q("?a ?c { ?a :amount ?b OPTIONAL { ?a :category ?c } }"),
            1,
        ),
        (
            "distinct-order",
            small,
            q("DISTINCT ?s { ?s :amount ?v } ORDER BY DESC(?v) ASC(?s) LIMIT 2"),
            1,
        ),
        ("distinct", small, q("DISTINCT ?s { ?s :category ?v }"), 1),
        (
            "order-limit",
            numeric,
            q("?x { ?s :p ?x } ORDER BY ?x LIMIT 1"),
            1,
        ),
        (
            "order-limit-4",
            numeric,
            q("?x { ?s :p ?x } ORDER BY DESC(?x) LIMIT 3"),
            4,
        ),
        ("count", small, q("(COUNT(*) AS ?n) { ?s :amount ?v }"), 1),
        ("sum", small, q("(SUM(?v) AS ?n) { ?s :amount ?v }"), 1),
        ("select-2", small, q("?s ?v { ?s :amount ?v }"), 2),
        ("select-iri-2", numeric, q("?s ?a { ?s :account ?a }"), 2),
        ("select-any-2", small, q("?o { ?s :next ?o }"), 2),
        ("avg-2", small, q("(AVG(?v) AS ?n) { ?s :amount ?v }"), 2),
        (
            "max",
            numeric,
            q("?s (MAX(?v) AS ?x) { ?s :p ?v } GROUP BY ?s"),
            1,
        ),
        (
            "group",
            small,
            q("?g (COUNT(*) AS ?n) { ?s :category ?g } GROUP BY ?g"),
            1,
        ),
        (
            "sum-join",
            small,
            q("(SUM(?v) AS ?n) { ?s :category ?g . ?s :amount ?v }"),
            1,
        ),
        ("path", small, ask("<urn:a> :next+ <urn:b>"), 1),
        (
            "contains",
            small,
            ask("?s :category ?g FILTER(CONTAINS(?g, 'ab'))"),
            1,
        ),
        (
            "strlen",
            small,
            ask("?s :category ?g FILTER(STRLEN(?g) < 5)"),
            1,
        ),
        (
            "ucase",
            columns::TEXT_SCHEMA,
            q("(UCASE(?n) AS ?v) { ?s <https://schema.org/name> ?n }"),
            1,
        ),
    ];
    for (name, schema, query, slots) in cases {
        let (issuers, _) = wallet(schema, &[(1, age(1, &["2009-05-23"]))]);
        let mut r = pq_request(issuers, &query);
        r.max_credentials = slots;
        if query.contains("SELECT") {
            r.max_results = 256;
        }
        let (_, t) = match r.shape_for_generation().and_then(|s| pq_template(&s)) {
            Ok(found) => found,
            Err(e) => {
                println!("SIZE {name}\trefused {e:?}");
                continue;
            }
        };
        let [a, b, c] = t.matrices.as_slice() else {
            unreachable!()
        };
        let run = |rewrite| {
            Circuit::from_rows_with(a, b, c, t.variables, t.inputs - 1, rewrite)
                .unwrap()
                .rewritten()
        };
        let size = |linear, digits| {
            let r = run(Rewrite::Fixed {
                prune: true,
                triples: true,
                linear,
                digits,
            });
            format!("{}x{}", r.constraints, r.variables)
        };
        let auto = Circuit::from_rows(a, b, c, t.variables, t.inputs - 1).unwrap();
        let best = auto.rewritten();
        let params = Params::for_circuit(&auto);
        let key = Key::new(std::sync::Arc::new(auto), params).unwrap();
        println!(
            "SIZE {name}\traw={}x{}\tdigits={}\tboth={}\tchosen={}x{}\t{key:?}",
            a.len(),
            t.variables,
            size(false, true),
            size(true, true),
            best.constraints,
            best.variables,
        );
    }
}

#[test]
fn registry_column_scan_is_exact() {
    use crate::{r1cs::Wire, relation::scan_registry};
    use ark_r1cs_std::prelude::*;
    use ark_relations::gr1cs::ConstraintSystem;
    let run = |codes: &[u32], cutoff: u32| {
        let cs = ConstraintSystem::new_ref();
        let cutoff = Wire::new_input(cs.clone(), || Ok(Fr::from(cutoff))).unwrap();
        let (digest, hit) = scan_registry(&cs, codes, &cutoff).unwrap();
        assert!(cs.is_satisfied().unwrap());
        (digest.value().unwrap(), hit.value().unwrap())
    };
    // No cutoff reaches the code of a row without a date.
    for cutoff in [10101, 20090523, 99991231] {
        for code in [
            registry::UNDATED,
            10101,
            20090522,
            20090523,
            20090524,
            99991231,
        ] {
            for position in [0, 6, 7, 63] {
                let mut codes = [registry::UNDATED; 64];
                codes[position] = code;
                let (digest, hit) = run(&codes, cutoff);
                assert_eq!(hit, code <= cutoff, "{code} {cutoff}");
                // The digest is that of the codes, whatever the cutoff.
                assert_eq!(digest, run(&codes, 20200229).0);
            }
        }
    }
    // The gadget recomputes the issuer's digest, including literal padding.
    let a = Authority::new(1);
    let (c, _) = a.issue(columns::SCHEMA, &age(1, &["2009-05-23", "2010-01-01"]), 1);
    let (opening, _) = registry::open(&c).unwrap();
    let (digest, hit) = run(&opening.dates[..columns::CAPACITY], 20090523);
    assert!(hit);
    assert_eq!(digest, opening.date_digest());
    assert!(!run(&opening.dates[..columns::CAPACITY], 20090522).1);
}

/// One listed issuer signs odd registry rows. It never erases, moves or joins
/// what another issuer signed.
mod odd_rows {
    use super::*;
    use ark_ff::Field;
    use columns::table::{encode, Table, SCALE, STRING};
    use oxrdf::{Literal, NamedNode, Term};

    const AMOUNT: usize = 2;
    const CATEGORY: usize = 4;

    fn amount(s: &str, v: i64) -> String {
        format!("<urn:{s}> <urn:payments:amount> \"{v}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n")
    }

    // The regular facts `a`, and the facts `b` after `edit`.
    fn credentials(
        schema: u64,
        a: &str,
        b: &str,
        edit: impl FnOnce(&mut Table, &Table),
    ) -> (Vec<Issuer>, Vec<Imported>) {
        let docs = [(1, age(1, &[]) + a), (2, age(2, &[]) + b)];
        let (mut issuers, mut wallet) = wallet(schema, &docs);
        let other = wallet[0].table().clone();
        let message = wallet[1].odd(&[2; 32], |t| edit(t, &other));
        let by = Authority::new(2);
        let list = Registry::new(vec![Fr::from(7u64), message]).unwrap();
        issuers[1] = by.issuer(schema, list.sign(&by.secret, &by.method, schema, 1));
        wallet[1].enlist(&list, &issuers[1].key);
        (issuers, wallet)
    }

    // Whether the holder can show that the query holds, in either slot order,
    // for the regular facts `a` and the facts `b` after `edit`.
    fn shown(
        schema: u64,
        a: &str,
        b: &str,
        edit: impl FnOnce(&mut Table, &Table),
        query: &str,
    ) -> bool {
        let (issuers, wallet) = credentials(schema, a, b, edit);
        let mut r = pq_request(issuers, &format!("PREFIX : <urn:payments:> {query}"));
        r.max_credentials = 2;
        r.max_results = 256;
        if query.contains("ORDER BY ?s") {
            r.checks.conditions = vec![crate::Condition::ShortIri];
        }
        let plan = r.admit(r.verification_key).unwrap();
        [[0, 1], [1, 0]].iter().any(|order| {
            let slots = order.map(|i| &wallet[i]);
            Relation::select(&r, &plan, &slots, &chosen())
                .is_ok_and(|rel| rel.statement.answer && satisfied_pq(rel))
        })
    }

    const SMALL: &str = "ASK { { SELECT (SUM(?v) AS ?t) { ?s :amount ?v } } FILTER(?t < 10) }";

    #[test]
    fn an_unused_row_erases_no_copy() {
        // The kinds word of an unused row with the blank bit is that of 3/2.
        let edit = |t: &mut Table, a: &Table| {
            t.pages[AMOUNT][0] = a.pages[AMOUNT][0];
            t.pages[AMOUNT][0][1] = Fr::from(3) * Fr::from(2).inverse().unwrap();
        };
        assert!(!shown(columns::SCHEMA, &amount("x", 50), "", edit, SMALL));
    }

    #[test]
    fn a_copy_with_another_value_erases_nothing() {
        let edit = |t: &mut Table, a: &Table| {
            t.pages[AMOUNT][0] = a.pages[AMOUNT][0];
            t.pages[AMOUNT][0][5] = Fr::from(0);
        };
        assert!(!shown(columns::SCHEMA, &amount("x", 50), "", edit, SMALL));
    }

    // The amount 7 of the second credential takes the identity of the amount
    // 50 of the first one, and the value 0.
    fn passing_for_fifty(t: &mut Table, a: &Table) {
        let seven = Fr::from(7 * SCALE);
        let row = t.pages[AMOUNT].iter_mut().find(|r| r[5] == seven).unwrap();
        row[3] = a.pages[AMOUNT][0][3];
        row[5] = Fr::from(0);
    }

    // Whether each query holds for the two amounts.
    fn with_another_value(queries: [&str; 2]) -> [bool; 2] {
        queries.map(|query| {
            let (a, b) = (amount("x", 50), amount("y", 7));
            shown(columns::SCHEMA, &a, &b, passing_for_fifty, query)
        })
    }

    #[test]
    fn distinct_keeps_another_value() {
        let query = |test: &str| {
            format!("ASK {{ {{ SELECT (SUM(?v) AS ?t) {{ {{ SELECT DISTINCT ?v {{ ?s :amount ?v }} }} }} }} FILTER(?t {test}) }}")
        };
        let queries = ["< 10", "= 50"].map(query);
        assert_eq!(
            with_another_value(queries.each_ref().map(|q| &**q)),
            [false, true]
        );
    }

    #[test]
    fn a_group_has_one_value() {
        let query = |n: u32| {
            format!("ASK {{ {{ SELECT ?v (COUNT(*) AS ?n) {{ ?s :amount ?v }} GROUP BY ?v }} FILTER(?n = {n}) }}")
        };
        let queries = [2, 1].map(query);
        assert_eq!(
            with_another_value(queries.each_ref().map(|q| &**q)),
            [false, true]
        );
    }

    #[test]
    fn another_value_joins_nothing() {
        let queries = [
            "ASK { <urn:x> :amount ?v . <urn:y> :amount ?v }",
            "ASK { <urn:x> :amount ?v . <urn:y> :amount ?w FILTER(?w < 10) }",
        ];
        assert_eq!(with_another_value(queries), [false, true]);
    }

    // The order of the subjects of two issuers follows from their terms and
    // never from the signed subject keys.
    #[test]
    fn a_copy_with_another_sort_key_erases_nothing() {
        let first = |v: u32| {
            let query = format!(
                "ASK {{ {{ SELECT ?v {{ ?s :amount ?v }} ORDER BY ?s LIMIT 1 }} FILTER(?v = {v}) }}"
            );
            let b = amount("a", 1) + &amount("m", 2);
            let edit = |t: &mut Table, a: &Table| {
                let row = a.pages[AMOUNT][0];
                let i = t.pages[AMOUNT].iter().position(|r| *r == row).unwrap();
                let last = columns::table::subject_key(&NamedNode::new_unchecked("urn:z"));
                t.subject_keys[AMOUNT][i] = last.unwrap();
            };
            shown(columns::NUMERIC_SCHEMA, &amount("a", 1), &b, edit, &query)
        };
        assert_eq!([2, 1].map(first), [false, true]);
    }

    #[test]
    fn a_signed_object_is_never_unbound() {
        let zero = |words: std::ops::Range<usize>| {
            move |t: &mut Table, _: &Table| {
                let least = -Fr::from(7 * SCALE);
                let row = t.pages[AMOUNT].iter_mut().find(|r| r[5] == least);
                row.unwrap()[words].fill(Fr::from(0));
            }
        };
        let b = amount("a", -7) + &amount("w", 6);
        let query = "ASK { { SELECT (MIN(?v) AS ?m) { ?s :amount ?v } } FILTER(?m >= 4) }";
        for words in [3..4, 3..5, 3..6] {
            let edit = zero(words);
            assert!(!shown(
                columns::NUMERIC_SCHEMA,
                &amount("x", 1),
                &b,
                edit,
                query
            ));
        }
    }

    // The one released term of a query in both slot orders. The relation only
    // holds if it is `regular`.
    fn releases(
        (issuers, wallet): &(Vec<Issuer>, Vec<Imported>),
        query: &str,
        regular: bool,
    ) -> Vec<Term> {
        let mut r = pq_request(
            issuers.clone(),
            &format!("PREFIX : <urn:payments:> {query}"),
        );
        r.max_credentials = 2;
        r.max_results = 16;
        let plan = r.admit(r.verification_key).unwrap();
        [[0, 1], [1, 0]]
            .map(|order| {
                let slots = order.map(|i| &wallet[i]);
                let rel = Relation::select(&r, &plan, &slots, &chosen()).unwrap();
                let rows = rel.statement.release.select.as_ref().unwrap().rows.clone();
                assert_eq!(satisfied_pq(rel), regular, "{query}");
                assert_eq!(rows.len(), 1, "{query}");
                rows[0].last().unwrap().clone().unwrap()
            })
            .to_vec()
    }

    #[test]
    fn a_released_term_has_the_value_that_was_compared() {
        let schema = columns::NUMERIC_SCHEMA;
        // The document of the second credential also holds the literal 100.
        let hundred = |s: &str| amount(s, 100).replace("amount", "p");
        let b = amount("y", 7) + &hundred("q");
        // The amount 7 reads 100 and compares as `v`.
        let odd = |v: i64| {
            credentials(schema, &amount("x", 50), &b, |t, _| {
                let seven = Fr::from(7 * SCALE);
                let row = t.pages[AMOUNT].iter_mut().find(|r| r[5] == seven);
                let row = row.unwrap();
                row[3] = encode(&Literal::from(100).into()).unwrap()[0];
                row[5] = Fr::from(v) * Fr::from(SCALE);
            })
        };
        let term = |v: i64| vec![Term::from(Literal::from(v)); 2];
        let (low, high) = (odd(0), odd(200));
        let honest = credentials(schema, &amount("x", 50), &b, |_, _| ());
        for (wallet, query, best) in [
            (&low, "SELECT (MIN(?v) AS ?m) { ?s :amount ?v }", 7),
            (&high, "SELECT (MAX(?v) AS ?m) { ?s :amount ?v }", 50),
            (&low, "SELECT ?v { ?s :amount ?v } ORDER BY ?v LIMIT 1", 7),
            (
                &high,
                "SELECT ?v { ?s :amount ?v } ORDER BY DESC(?v) LIMIT 1",
                50,
            ),
            (&low, "SELECT ?s ?v { ?s :amount ?v FILTER(?v < 10) }", 7),
        ] {
            assert_eq!(releases(wallet, query, false), term(100), "{query}");
            assert_eq!(releases(&honest, query, true), term(best), "{query}");
        }
    }

    #[test]
    fn the_text_of_an_iri_is_released() {
        let schema = columns::NUMERIC_SCHEMA;
        let p = |s: &str| amount(s, 1).replace("amount", "p");
        let (issuers, wallet) = credentials(schema, &p("x"), &p("y"), |_, _| ());
        let query = "PREFIX : <urn:payments:> SELECT (STR(?s) AS ?v) { ?s :p ?x }";
        let mut r = pq_request(issuers, query);
        r.max_credentials = 2;
        r.max_results = 16;
        let plan = r.admit(r.verification_key).unwrap();
        let text = |s: &str| vec![Some(Term::from(Literal::from(s)))];
        for order in [[0, 1], [1, 0]] {
            let slots = order.map(|i| &wallet[i]);
            let rel = Relation::select(&r, &plan, &slots, &chosen()).unwrap();
            let rows = &rel.statement.release.select.as_ref().unwrap().rows;
            assert_eq!(rows, &[text("urn:x"), text("urn:y")]);
            assert!(satisfied_pq(rel));
        }
    }

    #[test]
    fn a_label_stands_for_a_blank_node() {
        // The object has the kind of a literal and is released as a label.
        let schema = columns::SCHEMA;
        let b = "<urn:s> <urn:payments:next> _:b .\n";
        let wallet = credentials(schema, "", b, |_, _| ());
        let query = "SELECT ?o { ?s :next ?o }";
        let labels = releases(&wallet, query, true);
        assert!(labels.iter().all(Term::is_blank_node));
        let mut r = pq_request(
            wallet.0.clone(),
            &format!("PREFIX : <urn:payments:> {query}"),
        );
        r.max_credentials = 2;
        r.max_results = 16;
        let plan = r.admit(r.verification_key).unwrap();
        let fact = "<urn:s> <urn:payments:next> \"n\" .\n";
        let other = credentials(schema, "", fact, |_, _| ());
        let run = |wallet: &[Imported], issuers: Vec<Issuer>| {
            let mut r = r.clone();
            r.issuers = issuers;
            Relation::select(&r, &plan, &[&wallet[0], &wallet[1]], &chosen()).unwrap()
        };
        let named = run(&wallet.1, wallet.0.clone()).statement.release;
        let literal = run(&other.1, other.0.clone());
        assert!(satisfied_pq(literal.clone()));
        // Every private word that could make up for the kind and the value.
        let factor = crate::pq::dataset(&[other.1[0].message, other.1[1].message]);
        let [x, kind, value] = encode(&Literal::from("n").into()).unwrap();
        let rest = kind + value * factor;
        for word in [x, rest, x + rest * factor, x - rest * factor] {
            let mut wrong = literal.clone();
            wrong.statement.release = named.clone();
            wrong.statement.release.labels[0] = word;
            assert!(!satisfied_pq(wrong));
        }
    }

    #[test]
    fn a_signed_object_names_no_credential() {
        let query = "ASK { ?s :category ?g . GRAPH ?g { <urn:x> :amount ?v } }";
        let b = "<urn:s> <urn:payments:category> \"x\" .\n";
        for word in 1..=2u64 {
            let edit = |t: &mut Table, _: &Table| {
                t.pages[CATEGORY][0][3] = Fr::from(word);
                t.pages[CATEGORY][0][4] = Fr::from(STRING);
            };
            assert!(!shown(columns::SCHEMA, &amount("x", 1), b, edit, query));
        }
    }

    const NAMES: usize = 5;

    fn name(s: &str, v: &str) -> String {
        format!("<urn:{s}> <https://schema.org/name> \"{v}\" .\n")
    }

    // The facts `b` cannot change a regular answer `honest` in either slot
    // order after `edit`.
    fn unmoved(a: &str, b: &str, edit: impl FnOnce(&mut Table, &Table), query: &str, honest: bool) {
        let (issuers, wallet) = credentials(columns::SCHEMA, a, b, edit);
        let query = format!("PREFIX n: <https://schema.org/> PREFIX : <urn:> {query}");
        let mut r = pq_request(issuers, &query);
        r.max_credentials = 2;
        r.max_results = 256;
        let plan = r.admit(r.verification_key).unwrap();
        for order in [[0, 1], [1, 0]] {
            let slots = order.map(|i| &wallet[i]);
            if let Ok(rel) = Relation::select(&r, &plan, &slots, &chosen()) {
                assert!(rel.statement.answer == honest || !satisfied_pq(rel));
            }
        }
    }

    #[test]
    fn no_signed_string_comes_before_the_empty_one() {
        let (a, b) = (name("9", ""), name("1", "b"));
        let query = "ASK { :9 n:name ?x MINUS { SELECT ?x { ?s n:name ?x } ORDER BY ?x LIMIT 1 } }";
        let base = Fr::from(columns::table::TEXT_BASE);
        for value in [
            encode(&Literal::from("b").into()).unwrap()[2],
            -Fr::from(1),
            -Fr::from(2).pow([244]),
        ] {
            let edit = |t: &mut Table, _: &Table| {
                t.pages[NAMES][0][3] = base + value;
                t.pages[NAMES][0][5] = value;
            };
            unmoved(&a, &b, edit, query, false);
        }
    }

    #[test]
    fn no_signed_boolean_or_tagged_string_leaves_its_range() {
        let fact = |s: u8, o: &str| format!("<urn:{s}> <urn:payments:category> {o} .\n");
        let [no, yes] = ["false", "true"]
            .map(|v| format!("\"{v}\"^^<http://www.w3.org/2001/XMLSchema#boolean>"));
        for (a, b) in [(no.as_str(), yes.as_str()), ("\"\"@en", "\"b\"@en")] {
            let row = format!(
                "<urn:payments:category> ?v BIND(IF(?v = {a}, \"first\", \"second\") AS ?x)"
            );
            let query = format!(
                "ASK {{ :9 {row} MINUS {{ SELECT ?x {{ ?s {row} }} ORDER BY ?v ?x LIMIT 1 }} }}"
            );
            let (a, b) = (fact(9, a), fact(1, b));
            unmoved(&a, &b, |_, _| (), &query, false);
            for value in [-Fr::from(1), -Fr::from(1u128 << 108)] {
                unmoved(
                    &a,
                    &b,
                    |t, _| t.pages[CATEGORY][0][5] = value,
                    &query,
                    false,
                );
            }
        }
    }

    #[test]
    fn two_names_with_one_value_remove_no_row() {
        let word = |s: &str| encode(&Literal::from(s).into()).unwrap();
        let subject = encode(&NamedNode::new_unchecked("urn:1").into()).unwrap()[0];
        let facts = ["1", "2"].map(|s| name(s, "a") + &name(s, "b")).concat();
        let rest = |s: &str| {
            format!("{{ {{ :{s} n:name ?x }} MINUS {{ SELECT ?x {{ :{s} n:name ?x }} ORDER BY ?x LIMIT 1 }} }}")
        };
        let query = format!(
            "ASK {{ :9 n:name ?x MINUS {} MINUS {} }}",
            rest("1"),
            rest("2")
        );
        let edit = |t: &mut Table, _: &Table| {
            let page = &mut t.pages[NAMES];
            page.sort_by_key(|row| {
                let first = if row[0] == subject { "b" } else { "a" };
                (
                    row[0] == Fr::from(0),
                    row[0] != subject,
                    row[3] != word(first)[0],
                )
            });
            for row in page.iter_mut().filter(|row| row[3] == word("b")[0]) {
                row[5] = word("a")[2];
            }
        };
        let a = name("9", "a");
        unmoved(&a, &facts, |_, _| (), &query, true);
        unmoved(&a, &facts, edit, &query, true);
    }
}
