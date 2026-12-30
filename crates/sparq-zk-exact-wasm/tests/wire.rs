//! Native tests of the JSON forms. `tests/node.rs` covers the bindings.
#![cfg(not(target_arch = "wasm32"))]
mod common;
use common::{checks, issue, issue_for};
use serde_json::{json, Value};
use sparq_merkle_suite::columns::NUMERIC_SCHEMA;
use sparq_zk_exact::{
    service::{Acceptance, StoredRequest},
    Condition, Error, Evidence, Imported, TrustList,
};
use sparq_zk_exact_wasm::wire::{self, *};

#[test]
fn wallet_material_and_issuers_round_trip() {
    for checked in [false, true] {
        let issued = issue(checked);
        assert_eq!(
            decode_issuers(&issued.issuers()).unwrap(),
            std::slice::from_ref(&issued.issuer)
        );
        let credential = decode_credential(&issued.credential()).unwrap();
        assert_eq!(encode_credential(&credential), issued.credential());
        let (root, membership) = decode_registration(&issued.registration(), &credential).unwrap();
        assert_eq!((&root, &membership), (&issued.root, &issued.membership));
        Imported::import_registry(&credential, &root, &membership).unwrap();
    }
}

#[test]
fn templates_reach_the_request_unchanged() {
    let issued = issue(true);
    let digest = "uAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAE";
    let mut template = issued.template();
    template["checks"] = checks(digest);
    template["checks"]["earliestCreated"] = 7.into();
    template["inputCommitment"] = digest.into();
    let r = decode_template(&template.to_string()).unwrap();
    let mut one = [0; 32];
    one[31] = 1;
    assert_eq!(r.issuers, std::slice::from_ref(&issued.issuer));
    assert_eq!((r.from, r.until), (1, 90));
    assert_eq!((r.max_bytes, r.max_results), (1 << 20, 1));
    assert_eq!((r.min_credentials, r.max_credentials), (1, 1));
    assert_eq!(r.checks.earliest_created, Some(7));
    assert!(r.checks.validity_time.is_some());
    assert_eq!(r.checks.holder_binding, Some(vec![]));
    let status = r.checks.status.as_ref().unwrap();
    assert_eq!(
        (&status.accepted[..], status.allow_missing),
        (&[one][..], false)
    );
    assert_eq!(r.input_commitment, Some(one));

    // A pinned list replaces the issuers. The request carries only its digest.
    let url = "https://registry.example/issuers";
    let list = TrustList::pin(url.into(), std::slice::from_ref(&issued.issuer)).unwrap();
    let mut template = issued.template();
    template.as_object_mut().unwrap().remove("issuers");
    assert_eq!(decode_template(&template.to_string()), Err(Error::Issuer));
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let content = format!("u{}", URL_SAFE_NO_PAD.encode(&list.content));
    template["trustList"] = json!({"url": url, "content": content});
    let r = decode_template(&template.to_string()).unwrap();
    assert_eq!(r.trust_list, Some(list));
    assert_eq!(r.issuers, std::slice::from_ref(&issued.issuer));
    template["issuers"] = issued.template()["issuers"].clone();
    assert_eq!(decode_template(&template.to_string()), Err(Error::Issuer));
}

#[test]
fn conditions_signed_lists_and_pseudonyms_reach_the_request() {
    let issued = issue_for(NUMERIC_SCHEMA, true);
    let summary = issued.summary(&[0; common::SIGNED_BITS as usize / 8]);
    let template = issued.scoped(&summary);
    let r = decode_template(&template.to_string()).unwrap();
    assert_eq!(r.checks.conditions, [Condition::ShortIri]);
    let pseudonym = r.checks.pseudonym.as_ref().unwrap();
    assert_eq!((&*pseudonym.label, pseudonym.uses), ("vote-2027-03", 2));
    let signed = r.checks.signed_status.as_ref().unwrap();
    assert_eq!(signed.max_age_seconds, 89);
    assert_eq!(signed.lists.len(), 1);
    assert_eq!(signed.lists[0].issuer, 0);
    assert_eq!(signed.lists[0].snapshot.encode(), summary.as_bytes());
    StoredRequest::create_pq(r, common::SESSION).unwrap();

    type Change = fn(&mut Value);
    let changes: [(Change, Error); 9] = [
        (|c| c["conditions"] = json!(["short"]), Error::Encoding),
        (|c| c["conditions"] = "short-iri".into(), Error::Encoding),
        (|c| c["pseudonym"]["uses"] = 256.into(), Error::Encoding),
        (|c| c["pseudonym"]["index"] = 0.into(), Error::Encoding),
        (|c| c["signedStatus"]["maxAge"] = 1.into(), Error::Encoding),
        (
            |c| c["signedStatus"]["lists"][0]["url"] = "".into(),
            Error::Encoding,
        ),
        (
            |c| c["signedStatus"]["lists"][0]["issuer"] = 1.into(),
            Error::Issuer,
        ),
        // Another spelling, and another signed value.
        (
            |c| {
                let text = &mut c["signedStatus"]["lists"][0]["summary"];
                *text = format!("{} ", text.as_str().unwrap()).into();
            },
            Error::Encoding,
        ),
        (
            |c| {
                let text = &mut c["signedStatus"]["lists"][0]["summary"];
                let changed = text.as_str().unwrap().replace(":91", ":92");
                *text = changed.into();
            },
            Error::Issuer,
        ),
    ];
    for (i, (change, error)) in changes.into_iter().enumerate() {
        let mut wrong = template.clone();
        change(&mut wrong["checks"]);
        assert_eq!(decode_template(&wrong.to_string()), Err(error), "{i}");
    }
}

#[test]
fn an_answer_shows_its_conditions_and_its_pseudonym() {
    let mut accepted = Acceptance {
        conditions: vec![],
        session: common::SESSION,
        pseudonym: None,
        answer: false,
        select: None,
        graph: None,
    };
    let mut evidence = Evidence {
        conditions: vec![],
        answer: false,
        select: None,
        graph: None,
        commitment: [0; 32],
        pseudonym: None,
        proof: vec![],
    };
    let read = |text: String| serde_json::from_str::<Value>(&text).unwrap();
    let session = "uAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwM";
    let plain = json!({"answer": false, "session": session});
    assert_eq!(read(acceptance(&accepted)), plain);
    assert_eq!(read(wire::evidence(&evidence)), json!({"answer": false}));
    accepted.conditions = vec![Condition::ShortIri, Condition::TotalRange];
    accepted.pseudonym = Some(common::SESSION);
    evidence.conditions.clone_from(&accepted.conditions);
    evidence.pseudonym = accepted.pseudonym;
    let mut shown = json!({
        "answer": false, "conditions": ["short-iri", "total-range"], "pseudonym": session,
    });
    assert_eq!(read(wire::evidence(&evidence)), shown);
    shown["session"] = session.into();
    assert_eq!(read(acceptance(&accepted)), shown);
}

#[test]
fn unusual_encodings_are_refused() {
    let issued = issue(false);
    let issuers = issued.issuers();
    let edit = |f: &dyn Fn(&mut Value)| {
        let mut v: Value = serde_json::from_str(&issuers).unwrap();
        f(&mut v);
        decode_issuers(&v.to_string())
    };
    assert!(edit(&|_| {}).is_ok());
    let text = |v: &Value| v.as_str().unwrap().to_owned();
    // An unknown member could be a check that the caller believes in.
    assert!(edit(&|v| v[0]["note"] = 1.into()).is_err());
    assert!(edit(&|v| v[0]["schema"] = "LICENCE".into()).is_err());
    assert!(edit(&|v| v[0]["key"] = (text(&v[0]["key"]) + "=").into()).is_err());
    assert!(edit(&|v| v[0]["key"] = text(&v[0]["key"])[1..].into()).is_err());
    assert!(edit(&|v| v[0]["registry"]["size"] = "4".into()).is_err());
    // The field modulus is the first value that is not canonical.
    let modulus = "uMGROcuExoCm4UEW2gYFYXSgz6Eh5uXCRQ-H1k_AAAAE";
    assert!(edit(&|v| v[0]["registry"]["root"] = modulus.into()).is_err());
    let twice = issuers.replacen(r#""schema":"#, r#""schema":"LICENCE3","schema":"#, 1);
    assert_eq!(decode_issuers(&twice), Err(Error::Encoding));

    let mut template = issued.template();
    template["check"] = checks("u");
    assert_eq!(decode_template(&template.to_string()), Err(Error::Encoding));
    let mut short: Value = serde_json::from_str(&issued.registration()).unwrap();
    short["siblings"].as_array_mut().unwrap().pop();
    assert!(decode_registration(&short.to_string(), &issued.credential).is_err());
}

#[test]
fn a_decoded_root_must_carry_its_signature() {
    let issued = issue(false);
    let mut issuers: Value = serde_json::from_str(&issued.issuers()).unwrap();
    issuers[0]["registry"]["size"] = 5.into();
    let mut template = issued.template();
    template["issuers"] = issuers;
    let forged = decode_template(&template.to_string()).unwrap();
    assert!(matches!(
        StoredRequest::create_pq(forged, common::SESSION),
        Err(Error::Issuer)
    ));
}
