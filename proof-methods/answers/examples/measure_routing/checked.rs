//! Draft-only checks. Each row fixes its bounds before selection.
use super::*;
use sha2::{Digest, Sha256};
use sparq_merkle_suite::{
    columns::{self, ProofTimes, Purpose},
    metadata::multikey,
};
use sparq_zk_exact::{self as g16, Inputs, StatusPolicy, TrustList};

const URL: &str = "https://licensing.example/status";

pub(super) fn rows(
    authority: &Authority,
    base: &ExactG16,
    reps: usize,
    only: Option<&[String]>,
    label: Option<&str>,
) {
    for (id, checks, count) in [
        ("join-absence", &[][..], 1),
        ("payment-bag", &[], 1),
        ("group-count", &[], 4),
        ("age-trust", &["trustList"][..], 1),
        ("age-validity", &["validityTime"], 1),
        ("age-freshness", &["earliestCreated"], 1),
        ("age-holder", &["holderBinding"], 1),
        ("age-status", &["statusPolicy"], 1),
        ("age-agreed", &["inputCommitment"], 1),
        (
            "age-checked",
            &[
                "trustList",
                "validityTime",
                "earliestCreated",
                "holderBinding",
                "statusPolicy",
            ],
            1,
        ),
        (
            "age-multiple",
            &["validityTime", "earliestCreated", "holderBinding"],
            4,
        ),
    ] {
        if only.is_some_and(|v| !v.iter().any(|q| q == id)) {
            continue;
        }
        let (query, limit) = match id {
            "join-absence" => (
                "PREFIX : <urn:payments:> ASK { ?s :account ?a . ?s :amount ?v . FILTER NOT EXISTS { ?s :returned true } }",
                1,
            ),
            "payment-bag" => ("PREFIX : <urn:payments:> SELECT ?v { ?s :amount ?v }", 3),
            "group-count" => (
                "PREFIX : <urn:payments:> SELECT ?g (COUNT(*) AS ?n) { ?s :category ?g } GROUP BY ?g",
                4,
            ),
            _ => (licence::QUERIES[0].query.text, 1),
        };
        let req = request(query, &authority.keys(Method::ExactG16), base.declaration());
        let mut template = draft_request(base, &req);
        template.max_results = limit;
        template.max_credentials = count;
        template.min_credentials = count;
        let mut doc = licence::document(Variant::Base);
        let mut times = ProofTimes::default();
        let mut keys = vec![];
        let mut snapshots = vec![];
        if checks.contains(&"trustList") {
            template.issuers.insert(
                0,
                g16::Issuer {
                    schema: columns::SCHEMA,
                    iri: "https://second.example/".into(),
                    method: "https://second.example/#columns".into(),
                    key: sparq_zk::sig::SecretKey::generate().unwrap().public_key(),
                },
            );
            template.trust_list = Some(
                TrustList::pin("https://registry.example/list".into(), &template.issuers).unwrap(),
            );
        }
        let t = 1_767_225_600_000i64;
        if checks.contains(&"validityTime") {
            template.checks.validity_time = Some(t);
            times.expires = Some(t + 1);
        }
        if checks.contains(&"earliestCreated") {
            template.checks.earliest_created = Some(t);
            times.created = Some(t);
        }
        if checks.contains(&"holderBinding") {
            let holder = sparq_zk::sig::SecretKey::generate().unwrap();
            let pk = multikey(&holder.public_key()).unwrap();
            keys.push(holder);
            template.checks.holder_binding = Some(vec![]);
            doc += &format!(
                r#"
<{}> <https://www.w3.org/2018/credentials#confidenceMethod> _:m .
_:m <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://w3id.org/security#Multikey> .
_:m <https://w3id.org/security#publicKeyMultibase> "{pk}"^^<https://w3id.org/security#multibase> .
"#,
                licence::SUBJECT
            );
        }
        if checks.contains(&"statusPolicy") {
            let snapshot =
                g16::Snapshot::new(URL, &[Purpose::Revocation], &[0; 16384], 131072).unwrap();
            template.checks.status = Some(StatusPolicy {
                accepted: vec![snapshot.digest()],
                allow_missing: false,
            });
            snapshots.push(snapshot);
            doc += &format!(
                r#"
<{}> <https://www.w3.org/2018/credentials#credentialStatus> _:s .
_:s <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/ns/credentials/status#BitstringStatusListEntry> .
_:s <https://www.w3.org/ns/credentials/status#statusListCredential> <{URL}> .
_:s <https://www.w3.org/ns/credentials/status#statusListIndex> "139" .
_:s <https://www.w3.org/ns/credentials/status#statusPurpose> "revocation" .
"#,
                licence::CREDENTIAL
            );
        }
        let issue = || {
            (0..count)
                .map(|i| {
                    let mut text = doc.clone();
                    if checks.is_empty() {
                        payments(&mut text, id, i);
                    } else if count > 1 {
                        text += &format!("\n<{}> <urn:serial> \"{i}\" .\n", licence::CREDENTIAL);
                    }
                    authority.checked_columns(&text, times)
                })
                .collect::<Vec<_>>()
        };
        let issuer = time(reps, || (), |()| issue());
        let credentials = issue();
        let mut wallet = Wallet::default();
        for c in &credentials {
            wallet.columns.push(g16::Imported::import(c).unwrap());
        }
        let agreement = checks
            .contains(&"inputCommitment")
            .then(|| g16::Agreement::create(&[&wallet.columns[0]]).unwrap());
        template.input_commitment = agreement.as_ref().map(|a| a.commitment);
        let inputs = Inputs {
            keys: &keys,
            snapshots: &snapshots,
            agreement: agreement.as_ref(),
        };
        let start = Instant::now();
        let setup = g16::Setup::generate_for(&template).unwrap();
        let owner = setup.verifier().unwrap();
        let generation = start.elapsed().as_secs_f64();
        let bytes = setup.encode();
        let mut cache = g16::HolderCache::default();
        let start = Instant::now();
        let approved = cache.prefetch(owner.digest(), &bytes).unwrap();
        let cold = start.elapsed().as_secs_f64();
        let start = Instant::now();
        cache.prefetch(owner.digest(), &bytes).unwrap();
        let cached = start.elapsed().as_secs_f64();
        let mut result = measure_selection(&owner, &approved, &template, &wallet, &inputs, reps);
        if checks.is_empty() {
            let text = credentials
                .iter()
                .map(|c| c.document.as_str())
                .collect::<String>();
            let graph = sparq_core::Graph::load_str(&text, "ntriples").unwrap();
            if id == "join-absence" {
                assert!(sparq_engine::ask(&graph, query).unwrap());
                assert_eq!(result["result"]["Ask"], true);
            } else {
                let expected = sparq_engine::query(&graph, query).unwrap();
                let actual = &result["result"]["results"]["bindings"];
                assert_eq!(expected.rows.len(), limit as usize);
                assert_eq!(actual.as_array().unwrap().len(), limit as usize);
                let mut values = actual
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|row| {
                        expected
                            .vars
                            .iter()
                            .map(|v| row[v.as_str()]["value"].as_str().unwrap().to_owned())
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>();
                let mut plain = expected
                    .rows
                    .into_iter()
                    .map(|r| {
                        r.into_iter()
                            .map(|t| match t.unwrap() {
                                oxrdf::Term::Literal(l) => l.value().to_string(),
                                oxrdf::Term::NamedNode(n) => n.as_str().into(),
                                _ => unreachable!(),
                            })
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>();
                values.sort();
                plain.sort();
                assert_eq!(values, plain);
                if id == "payment-bag" {
                    assert_eq!(values, [["1250.00"], ["1250.00"], ["1310.50"]]);
                } else {
                    assert!(values.iter().all(|r| r[1] == "16"));
                }
            }
        }
        let digests = credentials
            .iter()
            .map(|c| format!("{:x}", Sha256::digest(&c.document)))
            .collect::<Vec<_>>();
        let info = serde_json::json!({
            "set":"routing","method_name":"exact-g16","method":g16::METHOD,"suite":columns::SUITE,
            "shape":g16::PROFILE,"query":id,"question":if checks.is_empty(){id}else{"age"},"variant":id,"query_text":query,
            "credentials":count,"issuers":template.issuers.len(),"bounds":{"credentials":count,"quads_per_credential":64,"results":limit},
            "checks":checks,"fixture_graph_sha256":digests,"reps":reps,"unit":"milliseconds",
            "issuer":issuer,"setup_s":generation,"key_generation_s":generation,"key_check_cold_s":cold,
            "key_validation_s":cold,"key_check_cached_s":cached,"prepare_s":generation+cold,
            "key_bytes":bytes.len(),"admitted":true,"result_kind":"exact"
        });
        result
            .as_object_mut()
            .unwrap()
            .extend(info.as_object().unwrap().clone());
        if let Some(label) = label {
            result["label"] = label.into();
        }
        println!("{RESULT_MARKER}{result}");
    }
}

fn payments(text: &mut String, id: &str, slot: u8) {
    use std::fmt::Write;
    match id {
        "join-absence" => {
            for i in 0..6 {
                writeln!(text, "<urn:s{i}> <urn:payments:account> <urn:a{i}> .").unwrap();
                writeln!(text,r#"<urn:s{i}> <urn:payments:amount> "10"^^<http://www.w3.org/2001/XMLSchema#integer> ."#).unwrap();
            }
            writeln!(text,r#"<urn:s0> <urn:payments:returned> "true"^^<http://www.w3.org/2001/XMLSchema#boolean> ."#).unwrap();
        }
        "payment-bag" => {
            for (i, v) in ["1250.00", "1250.00", "1310.50"].iter().enumerate() {
                writeln!(text,r#"<urn:s{i}> <urn:payments:amount> "{v}"^^<http://www.w3.org/2001/XMLSchema#decimal> ."#).unwrap();
            }
        }
        "group-count" => {
            for i in 0..16 {
                writeln!(
                    text,
                    "<urn:s{slot}-{i}> <urn:payments:category> <urn:g{}> .",
                    i % 4
                )
                .unwrap();
            }
        }
        _ => unreachable!(),
    }
    for i in text.lines().count()..64 {
        writeln!(text, "<urn:extra{slot}-{i}> <urn:note> <urn:value> .").unwrap();
    }
    assert_eq!(text.lines().count(), 64);
}
