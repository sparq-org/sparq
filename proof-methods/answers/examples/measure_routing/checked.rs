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
        let query = licence::QUERIES[0].query.text;
        let req = request(query, &authority.keys(Method::ExactG16), base.declaration());
        let mut template = draft_request(base, &req);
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
                    if count > 1 {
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
        let digests = credentials
            .iter()
            .map(|c| format!("{:x}", Sha256::digest(&c.document)))
            .collect::<Vec<_>>();
        let info = serde_json::json!({
            "set":"routing","method_name":"exact-g16","method":g16::METHOD,"suite":columns::SUITE,
            "shape":g16::PROFILE,"query":id,"question":"age","variant":id,"query_text":query,
            "credentials":count,"issuers":template.issuers.len(),"bounds":{"credentials":count,"quads_per_credential":64},
            "checks":checks,"fixture_graph_sha256":digests,"reps":reps,"unit":"milliseconds",
            "issuer":issuer,"setup_s":generation,"key_generation_s":generation,"key_check_cold_s":cold,
            "key_validation_s":cold,"key_check_cached_s":cached,"prepare_s":generation+cold,
            "key_bytes":bytes.len(),"admitted":true,"result":{"Ask":true},"result_kind":"exact"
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
