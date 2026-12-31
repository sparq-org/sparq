//! Which assertions sign an agent in. Each is written out in its canonical form, so that the
//! tests sign it without the canonicalization that they check.

use std::collections::BTreeMap;

use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{KeyPair, RsaKeyPair, RSA_PKCS1_SHA256};
use base64::engine::general_purpose::{STANDARD, URL_SAFE};
use base64::Engine;
use sha2::{Digest, Sha256, Sha384, Sha512};
use sparq_lws_authn::jose::{b64url, EcKey};
use sparq_lws_authn::{fetch, Exchange, Suite, Verified, SKEW_SECS};
use sparq_lws_authn_saml::{Saml, DS_NS, SAML2_TOKEN_TYPE, SAML_NS};

const IDP: &str = "https://idp.example/";
const SERVER: &str = "https://as.example";
const ALICE: &str = "https://alice.example/#me";
const APP: &str = "https://app.example/";
const BEARER: &str = "urn:oasis:names:tc:SAML:2.0:cm:bearer";
/// 2001-09-09T01:46:40Z.
const NOW: i64 = 1_000_000_000;

const ENVELOPED: &str = "http://www.w3.org/2000/09/xmldsig#enveloped-signature";
const EXCLUSIVE: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";
const ECDSA: &str = "http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha256";
const RSA: &str = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256";
const SHA256: &str = "http://www.w3.org/2001/04/xmlenc#sha256";

/// The parts of an assertion and its signature, all in canonical form.
#[derive(Clone)]
struct Parts {
    attributes: String,
    issuer: String,
    subject: String,
    conditions: String,
    /// The children of `SignedInfo`; `DIGEST` stands for the digest of the assertion.
    signed_info: String,
    /// What follows `SignedInfo`; `VALUE` stands for the signature.
    signature_value: String,
}

fn confirmation(attributes: &str) -> String {
    format!(
        r#"<saml:SubjectConfirmation Method="{BEARER}"><saml:SubjectConfirmationData {attributes}></saml:SubjectConfirmationData></saml:SubjectConfirmation>"#
    )
}

fn subject(name: &str, confirmations: &str) -> String {
    format!("<saml:Subject><saml:NameID>{name}</saml:NameID>{confirmations}</saml:Subject>")
}

/// `Conditions` for this server, with the validity given.
fn conditions(validity: &str) -> String {
    format!(
        "<saml:Conditions {validity}><saml:AudienceRestriction><saml:Audience>{SERVER}</saml:Audience></saml:AudienceRestriction></saml:Conditions>"
    )
}

const VALID: &str = r#"NotBefore="2001-09-09T01:46:00Z" NotOnOrAfter="2001-09-09T01:50:00Z""#;

fn transform(algorithm: &str) -> String {
    format!(r#"<ds:Transform Algorithm="{algorithm}"></ds:Transform>"#)
}

fn reference(uri: &str, transforms: &str, digest: &str) -> String {
    format!(
        r#"<ds:Reference URI="{uri}"><ds:Transforms>{transforms}</ds:Transforms><ds:DigestMethod Algorithm="{digest}"></ds:DigestMethod><ds:DigestValue>DIGEST</ds:DigestValue></ds:Reference>"#
    )
}

fn methods(canonicalization: &str, signature: &str) -> String {
    format!(
        r#"<ds:CanonicalizationMethod Algorithm="{canonicalization}"></ds:CanonicalizationMethod><ds:SignatureMethod Algorithm="{signature}"></ds:SignatureMethod>"#
    )
}

fn both() -> String {
    transform(ENVELOPED) + &transform(EXCLUSIVE)
}

impl Default for Parts {
    fn default() -> Self {
        let until = format!(r#"NotOnOrAfter="2001-09-09T01:49:00Z" Recipient="{APP}""#);
        Self {
            attributes: r#"ID="_1" Version="2.0""#.into(),
            issuer: format!("<saml:Issuer>{IDP}</saml:Issuer>"),
            subject: subject(ALICE, &confirmation(&until)),
            conditions: conditions(VALID),
            signed_info: methods(EXCLUSIVE, ECDSA) + &reference("#_1", &both(), SHA256),
            signature_value: "<ds:SignatureValue>VALUE</ds:SignatureValue>".into(),
        }
    }
}

impl Parts {
    /// The assertion with `signature` in its place.
    fn assertion(&self, signature: &str) -> String {
        format!(
            r#"<saml:Assertion xmlns:saml="{SAML_NS}" {}>{}{signature}{}{}</saml:Assertion>"#,
            self.attributes, self.issuer, self.subject, self.conditions
        )
    }

    fn signature(
        &self,
        digest: impl Fn(&[u8]) -> Vec<u8>,
        sign: impl Fn(&[u8]) -> Vec<u8>,
    ) -> String {
        let digest = STANDARD.encode(digest(self.assertion("").as_bytes()));
        let info = self.signed_info.replace("DIGEST", &digest);
        let canonical = format!(r#"<ds:SignedInfo xmlns:ds="{DS_NS}">{info}</ds:SignedInfo>"#);
        let value = STANDARD.encode(sign(canonical.as_bytes()));
        format!(
            r#"<ds:Signature xmlns:ds="{DS_NS}"><ds:SignedInfo>{info}</ds:SignedInfo>{}</ds:Signature>"#,
            self.signature_value.replace("VALUE", &value)
        )
    }

    /// The signed assertion, not yet encoded.
    fn signed(&self, key: &EcKey) -> String {
        let signature = self.signature(sha256, |message| key.sign(message));
        self.assertion(&signature)
    }
}

fn sha256(message: &[u8]) -> Vec<u8> {
    Sha256::digest(message).to_vec()
}

/// An identity provider with a P-256 key, and a server that trusts it.
fn trusted() -> (EcKey, Saml) {
    let key = EcKey::generate("idp");
    let idps = BTreeMap::from([(IDP.to_owned(), key.public_jwk().to_string())]);
    (key, Saml::new(idps).unwrap())
}

fn verify(server: &Saml, xml: &str) -> Result<Verified, String> {
    server.verify_at(&b64url(xml.as_bytes()), SERVER, NOW)
}

fn alice(expires: i64) -> Verified {
    Verified {
        subject: ALICE.into(),
        client: APP.into(),
        expires,
    }
}

#[tokio::test]
async fn the_suite_checks_an_assertion_for_its_server_and_now() {
    let (key, server) = trusted();
    let token = b64url(Parts::default().signed(&key).as_bytes());
    let policy = fetch::Policy::default();
    let http = fetch::fetch_client(&policy).unwrap();
    let exchange = |authorization_server, now| Exchange {
        subject_token: &token,
        subject_token_type: SAML2_TOKEN_TYPE,
        authorization_server,
        token_endpoint: "https://as.example/token",
        dpop: None,
        now,
        fetch: policy,
        http: &http,
    };
    // Confirmed until 01:49:00, a minute before the conditions end.
    let verified = server.verify(&exchange(SERVER, NOW)).await;
    assert_eq!(verified, Ok(alice(NOW + 140)));
    let elsewhere = server.verify(&exchange("https://b.example", NOW)).await;
    assert!(elsewhere.unwrap_err().contains("AudienceRestriction"));
    let later = server.verify(&exchange(SERVER, NOW + 3600)).await;
    assert!(later.unwrap_err().contains("validity period"));
}

#[test]
fn an_assertion_is_read_in_every_encoding_in_use() {
    let (key, server) = trusted();
    let xml = Parts::default().signed(&key);
    let lines = |text: String| {
        let lines: Vec<_> = text.as_bytes().chunks(64).collect();
        lines.join(&b"\r\n "[..])
    };
    // A document whose encoding needs padding and holds `+` or `/`.
    let xml = format!("{xml}<!-- \u{ff}\u{fe}?>?~ -->");
    for token in [
        b64url(xml.as_bytes()).into_bytes(),
        URL_SAFE.encode(&xml).into_bytes(),
        STANDARD.encode(&xml).into_bytes(),
        lines(STANDARD.encode(&xml)),
        lines(URL_SAFE.encode(&xml)),
    ] {
        let token = String::from_utf8(token).unwrap();
        let verified = server.verify_at(&token, SERVER, NOW);
        assert_eq!(verified, Ok(alice(NOW + 140)), "{token}");
    }
    let refused = |bytes: &[u8]| server.verify_at(&b64url(bytes), SERVER, NOW).unwrap_err();
    assert_eq!(refused(&[0xff]), "the assertion is not UTF-8");
    let padded = |n: usize| [xml.as_bytes(), &vec![b' '; n - xml.len()]].concat();
    let largest = b64url(&padded(256 * 1024));
    assert!(server.verify_at(&largest, SERVER, NOW).is_ok());
    let larger = refused(&padded(256 * 1024 + 1));
    assert_eq!(larger, "the assertion is too large");
    let garbage = server.verify_at("<saml/>", SERVER, NOW).unwrap_err();
    assert!(garbage.contains("not a base64url-encoded"), "{garbage}");
}

#[test]
fn each_part_of_the_assertion_is_needed() {
    let (key, server) = trusted();
    let good = Parts::default();
    type Edit = Box<dyn Fn(&mut Parts)>;
    let attributes = |text: &'static str| -> Edit { Box::new(|p| p.attributes = text.into()) };
    let issuer = |text: &'static str| -> Edit { Box::new(|p| p.issuer = text.into()) };
    let subject_of = |text: String| -> Edit { Box::new(move |p| p.subject = text.clone()) };
    let conditions_of = |text: String| -> Edit { Box::new(move |p| p.conditions = text.clone()) };
    let named = |name: &str| subject_of(good.subject.replace(ALICE, name));
    for (edit, reason) in [
        (attributes(r#"ID="_1" Version="1.1""#), "not SAML 2.0"),
        (attributes(r#"ID="_1""#), "not SAML 2.0"),
        (attributes(r#"Version="2.0""#), "has no ID"),
        (attributes(r#"ID="" Version="2.0""#), "has no ID"),
        (issuer(""), "names no Issuer"),
        (
            issuer("<saml:Issuer>https://b.example/</saml:Issuer>"),
            "https://b.example/ is not a trusted identity provider",
        ),
        (subject_of(String::new()), "names no subject"),
        (
            subject_of("<saml:Subject></saml:Subject>".into()),
            "names no subject",
        ),
        (named(" "), "names no subject"),
        (named("alice"), "NameID is not a URI"),
        (named("urn:alice"), "NameID is not an http(s) URL"),
        (conditions_of(String::new()), "has no Conditions"),
        (
            conditions_of(conditions(r#"NotOnOrAfter="2001-09-09T01:50:00Z""#)),
            "Conditions NotBefore is missing",
        ),
        (
            conditions_of(conditions(r#"NotBefore="2001-09-09T01:46:00Z""#)),
            "Conditions NotOnOrAfter is missing",
        ),
        (
            conditions_of(conditions(VALID).replace("2001-09-09T01:50", "2001-02-30T01:50")),
            "Conditions NotOnOrAfter is missing or not an xsd:dateTime",
        ),
        (
            conditions_of(conditions(VALID).replace(SERVER, "https://b.example")),
            "AudienceRestriction of the assertion does not include",
        ),
    ] {
        let mut parts = good.clone();
        edit(&mut parts);
        let refused = verify(&server, &parts.signed(&key)).unwrap_err();
        assert!(refused.contains(reason), "{reason}: {refused}");
    }
    let http = named("http://alice.example/");
    let mut parts = good.clone();
    http(&mut parts);
    let verified = verify(&server, &parts.signed(&key)).unwrap();
    assert_eq!(verified.subject, "http://alice.example/");
    // The names count only in the namespace of SAML.
    let other = good.signed(&key).replace(SAML_NS, "urn:other");
    assert_eq!(
        verify(&server, &other).unwrap_err(),
        "the subject token is not a saml:Assertion"
    );
    let response = good.signed(&key).replace("saml:Assertion", "saml:Response");
    assert_eq!(
        verify(&server, &response).unwrap_err(),
        "the subject token is not a saml:Assertion"
    );
}

/// The skew counts on both ends, to the second. The assertion says 01:46:00 to 01:50:00, its
/// confirmation what the test gives it.
#[test]
fn validity_is_checked_to_the_second() {
    let (key, server) = trusted();
    let at = |parts: &Parts, now: i64| {
        let token = b64url(parts.signed(&key).as_bytes());
        server.verify_at(&token, SERVER, now)
    };
    let confirmed = |attributes: &str| Parts {
        subject: subject(ALICE, &confirmation(attributes)),
        ..Parts::default()
    };
    let (begin, end) = (NOW - 40, NOW + 200);
    let long = format!(r#"NotOnOrAfter="2001-09-09T03:00:00Z" Recipient="{APP}""#);
    let parts = confirmed(&long);
    let outside = Err("the assertion is outside its validity period".to_owned());
    assert_eq!(at(&parts, begin - SKEW_SECS), Ok(alice(end)));
    assert_eq!(at(&parts, begin - SKEW_SECS - 1), outside);
    assert_eq!(at(&parts, end + SKEW_SECS - 1), Ok(alice(end)));
    assert_eq!(at(&parts, end + SKEW_SECS), outside);

    // A confirmation from 01:47:00 to 01:48:00.
    let parts = confirmed(&format!(
        r#"NotBefore="2001-09-09T01:47:00Z" NotOnOrAfter="2001-09-09T01:48:00Z" Recipient="{APP}""#
    ));
    let (begin, end) = (NOW + 20, NOW + 80);
    let failed = |reason: &str| Err(reason.to_owned());
    assert_eq!(at(&parts, begin - SKEW_SECS), Ok(alice(end)));
    assert_eq!(
        at(&parts, begin - SKEW_SECS - 1),
        failed("the subject confirmation is not yet valid")
    );
    assert_eq!(at(&parts, end + SKEW_SECS - 1), Ok(alice(end)));
    assert_eq!(
        at(&parts, end + SKEW_SECS),
        failed("the subject confirmation has expired")
    );
}

#[test]
fn every_part_of_the_signature_is_needed() {
    let (key, server) = trusted();
    let info = |text: String| Parts {
        signed_info: text,
        ..Parts::default()
    };
    let value = |text: &str| Parts {
        signature_value: text.into(),
        ..Parts::default()
    };
    let referring = |text: String| info(methods(EXCLUSIVE, ECDSA) + &text);
    let transforms = |text: String| referring(reference("#_1", &text, SHA256));
    let good = Parts::default().signed_info;
    let without = |element: &str| {
        let open = good.find(&format!("<ds:{element}")).unwrap();
        let close = format!("</ds:{element}>");
        let end = good.find(&close).unwrap() + close.len();
        info(format!("{}{}", &good[..open], &good[end..]))
    };
    let (enveloped, exclusive) = (transform(ENVELOPED), transform(EXCLUSIVE));
    let unacceptable = "has a transform this server does not accept";
    let needed = "must apply the enveloped-signature and exclusive";
    let once = reference("#_1", &both(), SHA256);
    let sha1 = "http://www.w3.org/2000/09/xmldsig#sha1";
    for (parts, reason) in [
        (
            without("CanonicalizationMethod"),
            "names no CanonicalizationMethod",
        ),
        (without("SignatureMethod"), "names no SignatureMethod"),
        (without("Reference"), "must have exactly one reference"),
        (without("Transforms"), needed),
        (without("DigestMethod"), "names no DigestMethod"),
        (without("DigestValue"), "has no DigestValue"),
        (
            info(methods("http://www.w3.org/TR/2001/REC-xml-c14n-20010315", ECDSA) + &once),
            "not canonicalized with exclusive",
        ),
        (
            info(methods(EXCLUSIVE, RSA) + &once),
            "does not fit the identity provider's key",
        ),
        (
            info(methods(EXCLUSIVE, "urn:x") + &once),
            "does not fit the identity provider's key",
        ),
        (referring(once.repeat(2)), "must have exactly one reference"),
        (
            referring(once.replace("#_1", "#_2")),
            "does not reference the assertion",
        ),
        (
            referring(once.replace("#_1", "")),
            "does not reference the assertion",
        ),
        (
            referring(reference("#_1", &both(), sha1)),
            "unsupported digest",
        ),
        (
            referring(once.replace("DIGEST", "*")),
            "DigestValue is not base64",
        ),
        (
            referring(once.replace("DIGEST", "AAAA")),
            "digest does not match",
        ),
        (transforms(enveloped.clone()), needed),
        (transforms(exclusive.clone()), needed),
        (transforms(format!("{exclusive}{enveloped}")), unacceptable),
        (transforms(format!("{enveloped}{}", both())), unacceptable),
        (transforms(format!("{}{exclusive}", both())), unacceptable),
        (transforms(both() + &transform("urn:x")), unacceptable),
        (
            transforms(
                both()
                    .replace("ds:Transform ", "ds:Other ")
                    .replace("ds:Transform>", "ds:Other>"),
            ),
            unacceptable,
        ),
        (value(""), "has no SignatureValue"),
        (
            value("<ds:SignatureValue>*</ds:SignatureValue>"),
            "SignatureValue is not base64",
        ),
        (
            value("<ds:SignatureValue>AAAA</ds:SignatureValue>"),
            "signature does not verify",
        ),
    ] {
        let refused = verify(&server, &parts.signed(&key)).unwrap_err();
        assert!(refused.contains(reason), "{reason}: {refused}");
    }
    let parts = Parts::default();
    let another = verify(&server, &parts.signed(&EcKey::generate("other")));
    assert_eq!(
        another.unwrap_err(),
        "the assertion's signature does not verify"
    );
    let refused = |xml: &str| verify(&server, xml).unwrap_err();
    assert_eq!(refused(&parts.assertion("")), "the assertion is not signed");
    let signature = parts.signature(sha256, |message| key.sign(message));
    let twice = parts.assertion(&signature.repeat(2));
    assert_eq!(
        refused(&twice),
        "the assertion carries more than one signature"
    );
    let empty = format!(r#"<ds:Signature xmlns:ds="{DS_NS}"></ds:Signature>"#);
    assert_eq!(
        refused(&parts.assertion(&empty)),
        "the signature has no SignedInfo"
    );
}

/// Another element with the ID of the assertion could be what was signed.
#[test]
fn the_id_of_the_assertion_is_its_own() {
    let (key, server) = trusted();
    let advice = |attribute: &str| {
        Parts {
        issuer: format!(
            "<saml:Issuer>{IDP}</saml:Issuer><saml:Advice><saml:Note {attribute}></saml:Note></saml:Advice>"
        ),
        ..Parts::default()
    }
    };
    for name in ["ID", "Id", "AssertionID"] {
        let refused = verify(&server, &advice(&format!(r#"{name}="_1""#)).signed(&key));
        assert_eq!(
            refused.unwrap_err(),
            "the assertion's ID is not unique in the document"
        );
    }
    for other in [r#"ID="_2""#, r#"Name="_1""#] {
        assert!(
            verify(&server, &advice(other).signed(&key)).is_ok(),
            "{other}"
        );
    }
}

/// What was signed is the canonical form, so another way to write the same document verifies,
/// and any other change does not.
#[test]
fn the_signature_covers_what_the_document_says() {
    let (key, server) = trusted();
    let xml = Parts::default().signed(&key);
    let app = format!(r#"Recipient="{APP}">"#);
    for (from, to) in [
        (
            r#"ID="_1" Version="2.0""#,
            r#"Version='2.0'  ID = "&#x5F;1" xmlns:x="urn:x""#,
        ),
        ("></saml:SubjectConfirmationData>", " />"),
        ("></ds:Transform>", "/>"),
        ("<saml:Conditions", "<!-- a comment --><saml:Conditions"),
        ("https://alice", "https://<!-- a comment -->alice"),
        (
            "https://alice.example/#me",
            "<![CDATA[https://alice]]>.example/&#35;me",
        ),
        (
            "<saml:Assertion",
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n<saml:Assertion",
        ),
    ] {
        assert_ne!(xml.replace(from, to), xml, "{from}");
        let verified = verify(&server, &xml.replace(from, to));
        assert_eq!(verified, Ok(alice(NOW + 140)), "{to}");
    }
    for (from, to) in [
        ("https://alice", "https://malice"),
        ("<saml:Conditions", " <saml:Conditions"),
        (app.as_str(), r#"Recipient="https://b.example/">"#),
        ("01:50:00Z", "01:55:00Z"),
        ("Version=\"2.0\"", "Version=\"2.0\" saml:x=\"\""),
    ] {
        assert_ne!(xml.replace(from, to), xml, "{from}");
        let refused = verify(&server, &xml.replace(from, to)).unwrap_err();
        assert!(refused.contains("digest does not match"), "{to}: {refused}");
    }
}

#[test]
fn an_rsa_key_and_the_longer_digests() {
    let key = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
    let pem = format!(
        "-----BEGIN RSA PUBLIC KEY-----\n{}\n-----END RSA PUBLIC KEY-----",
        STANDARD.encode(key.public_key().as_ref())
    );
    let server = Saml::new(BTreeMap::from([(IDP.to_owned(), pem)])).unwrap();
    let random = aws_lc_rs::rand::SystemRandom::new();
    let sign = |message: &[u8]| {
        let mut signature = vec![0; key.public_modulus_len()];
        key.sign(&RSA_PKCS1_SHA256, &random, message, &mut signature)
            .unwrap();
        signature
    };
    type Hash = fn(&[u8]) -> Vec<u8>;
    let digests: [(&str, Hash); 3] = [
        (SHA256, sha256),
        ("http://www.w3.org/2001/04/xmldsig-more#sha384", |m| {
            Sha384::digest(m).to_vec()
        }),
        ("http://www.w3.org/2001/04/xmlenc#sha512", |m| {
            Sha512::digest(m).to_vec()
        }),
    ];
    for (algorithm, digest) in digests {
        let parts = Parts {
            signed_info: methods(EXCLUSIVE, RSA) + &reference("#_1", &both(), algorithm),
            ..Parts::default()
        };
        let good = parts.assertion(&parts.signature(digest, sign));
        assert_eq!(verify(&server, &good), Ok(alice(NOW + 140)), "{algorithm}");
        let forged = parts.assertion(&parts.signature(digest, |_| sign(b"another message")));
        assert_eq!(
            verify(&server, &forged).unwrap_err(),
            "the assertion's signature does not verify"
        );
    }
}

/// `InclusiveNamespaces` names prefixes that the canonical form keeps though no element uses them.
#[test]
fn inclusive_prefixes_are_part_of_what_is_signed() {
    let (key, server) = trusted();
    let inclusive = |algorithm: &str, prefixes: &str| {
        format!(
            r#"Algorithm="{algorithm}"><ec:InclusiveNamespaces xmlns:ec="{EXCLUSIVE}" PrefixList="{prefixes}"></ec:InclusiveNamespaces>"#
        )
    };
    let exclusive = format!(r#"Algorithm="{EXCLUSIVE}">"#);
    let mut parts = Parts::default();
    // `xs` is declared where it is not used, as `xsi:type` values need it.
    parts.attributes = format!(r#"xmlns:xs="urn:xs" {}"#, parts.attributes);
    let refused = verify(&server, &parts.signed(&key)).unwrap_err();
    assert!(refused.contains("digest does not match"), "{refused}");
    let transform = parts.signed_info.rfind(&exclusive).unwrap();
    let (head, tail) = parts.signed_info.split_at(transform);
    parts.signed_info =
        head.to_owned() + &tail.replacen(&exclusive, &inclusive(EXCLUSIVE, "xs"), 1);
    assert_eq!(verify(&server, &parts.signed(&key)), Ok(alice(NOW + 140)));
    // The method of `SignedInfo` has a list of its own. Here `ds` is declared there anyway.
    parts.signed_info = parts
        .signed_info
        .replacen(&exclusive, &inclusive(EXCLUSIVE, "ds"), 1);
    assert_eq!(verify(&server, &parts.signed(&key)), Ok(alice(NOW + 140)));
}
