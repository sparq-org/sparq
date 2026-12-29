//! Native tests of the JSON forms. `tests/node.rs` covers the bindings.
#![cfg(not(target_arch = "wasm32"))]
mod common;
use common::{checks, issue};
use serde_json::{json, Value};
use sparq_zk_exact::{service::StoredRequest, Error, Imported, TrustList};
use sparq_zk_exact_wasm::wire::*;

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
