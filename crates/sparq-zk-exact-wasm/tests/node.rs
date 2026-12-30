//! The exported API in a real wasm32 runtime:
//! `cargo test --release --target wasm32-unknown-unknown` with
//! `wasm-bindgen-test-runner`. An unoptimised prover is too slow to be useful.
#![cfg(target_arch = "wasm32")]
mod common;
use common::{
    checks, issue, issue_for, Issued, BITS, DOMAIN, LIST, SEED, SESSION, SIGNED_BITS, STATUS,
};
use js_sys::{Error, Object, Reflect};
use sparq_merkle_suite::columns::NUMERIC_SCHEMA;
use sparq_zk_exact_wasm::*;
use wasm_bindgen::{prelude::*, JsCast};
use wasm_bindgen_futures::JsFuture;
use wasm_bindgen_test::wasm_bindgen_test;

/// The JavaScript side of an application, with a settable clock.
struct Host(JsValue);

impl Host {
    fn new() -> Self {
        Self(
            js_sys::eval(
                r#"(() => {
  const seen = new Set();
  const host = { second: 5, stored: 0, shown: [] };
  host.clock = {
    now: () => host.second,
    waitUntil: (second) => { host.second = second; },
  };
  host.store = (challenge, from, until) => {
    if (!(challenge instanceof Uint8Array) || challenge.length !== 32) throw new Error('challenge');
    if (host.second < from || host.second > until) return 'window';
    const name = challenge.join();
    if (seen.has(name)) return 'replay';
    seen.add(name);
    host.stored += 1;
    return 'accepted';
  };
  host.pair = (challenge, from, until, pseudonym) => {
    if (!(pseudonym instanceof Uint8Array) || pseudonym.length !== 32) throw new Error('pseudonym');
    const name = pseudonym.join();
    if (seen.has(name)) return 'replay';
    const outcome = host.store(challenge, from, until);
    if (outcome === 'accepted') seen.add(name);
    return outcome;
  };
  host.later = async (...args) => { await null; return host.store(...args); };
  host.approve = (answer) => { host.shown.push(answer); return true; };
  return host;
})()"#,
            )
            .unwrap(),
        )
    }
    fn get(&self, name: &str) -> JsValue {
        Reflect::get(&self.0, &name.into()).unwrap()
    }
    fn at(&self, second: f64) {
        Reflect::set(&self.0, &"second".into(), &second.into()).unwrap();
    }
    fn clock(&self) -> HolderClock {
        self.get("clock").unchecked_into()
    }
    fn stored(&self) -> f64 {
        self.get("stored").as_f64().unwrap()
    }
    async fn verify(&self, r: &VerifierRequest, bytes: &[u8], store: &str) -> Outcome {
        settle(r.verify(bytes, DOMAIN, self.get(store).unchecked_into(), None)).await
    }
    async fn pair(&self, r: &VerifierRequest, bytes: &[u8]) -> Outcome {
        let [store, pair] = ["store", "pair"].map(|name| self.get(name));
        let pair = Some(pair.unchecked_into());
        settle(r.verify(bytes, DOMAIN, store.unchecked_into(), pair)).await
    }
}

type Outcome = Result<serde_json::Value, String>;

async fn settle(promise: AcceptancePromise) -> Outcome {
    match JsFuture::from(promise.unchecked_into::<js_sys::Promise>()).await {
        Ok(v) => Ok(serde_json::from_str(&v.as_string().unwrap()).unwrap()),
        Err(e) => Err(message(e)),
    }
}

fn message(e: impl Into<JsValue>) -> String {
    let e: Error = e.into().dyn_into().expect("a JavaScript Error");
    e.message().into()
}

fn function(body: &str) -> JsValue {
    js_sys::eval(&format!("({body})")).unwrap()
}

fn created(issued: &Issued) -> VerifierRequest {
    VerifierRequest::create(&issued.template().to_string(), &SESSION)
        .map_err(message)
        .unwrap()
}

fn restored(issued: &Issued, carrier: &[u8]) -> VerifierRequest {
    VerifierRequest::restore(carrier, &issued.issuers(), &SESSION)
        .map_err(message)
        .unwrap()
}

fn wallet(issued: &Issued) -> Wallet {
    let mut wallet = Wallet::new();
    let index = wallet
        .import_credential(&issued.credential(), &issued.registration())
        .map_err(message)
        .unwrap();
    assert_eq!(index, 0);
    wallet
}

struct Present<'a> {
    host: &'a Host,
    origin: &'a str,
    selection: Vec<u32>,
    min_registry: u32,
    at: f64,
    clock: HolderClock,
    consent: JsValue,
    options: Option<PresentOptions>,
}

impl<'a> Present<'a> {
    fn new(host: &'a Host) -> Self {
        Self {
            host,
            origin: DOMAIN,
            selection: vec![0],
            min_registry: 4,
            at: 6.0,
            clock: host.clock(),
            consent: host.get("approve"),
            options: None,
        }
    }
    fn run(self, request: &HolderRequest, wallet: &Wallet) -> Result<Vec<u8>, String> {
        self.host.at(5.0);
        request
            .present(
                self.origin,
                wallet,
                self.selection,
                self.min_registry,
                self.at,
                &self.clock,
                &self.consent.unchecked_into(),
                self.options,
            )
            .map_err(message)
    }
}

#[wasm_bindgen_test]
async fn answers_are_accepted_once_and_only_unchanged() {
    let host = Host::new();
    let issued = issue(false);
    let carrier = created(&issued).carrier();
    let request = HolderRequest::read(&carrier, &issued.issuers())
        .map_err(message)
        .unwrap();
    assert_eq!(request.carrier(), carrier);
    let report: serde_json::Value = serde_json::from_str(&request.explain()).unwrap();
    assert!(report["firstFailure"].is_null());
    assert_eq!(report["publicTail"], false);
    let bytes = Present::new(&host).run(&request, &wallet(&issued)).unwrap();
    assert_eq!(host.get("second"), 6.0);
    assert!(bytes.len() as u64 <= report["encodedBytes"].as_u64().unwrap());
    let shown = js_sys::Array::from(&host.get("shown"));
    assert_eq!(shown.get(0).as_string().unwrap(), r#"{"answer":true}"#);

    // The verifier may have restarted: only its saved state is left.
    let verifier = restored(&issued, &carrier);
    let text = String::from_utf8(bytes.clone()).unwrap();
    let proof = text.find("proofValue").unwrap() + 5000;
    let mut flipped = bytes.clone();
    flipped[proof] = if flipped[proof] == b'A' { b'B' } else { b'A' };
    assert_eq!(
        host.verify(&verifier, &flipped, "store").await,
        Err("Proof".into())
    );
    let denied = text.replace(r#""boolean":true"#, r#""boolean":false"#);
    assert_ne!(denied, text);
    assert_eq!(
        host.verify(&verifier, denied.as_bytes(), "store").await,
        Err("Proof".into())
    );
    assert_eq!(
        host.verify(&verifier, &bytes[..bytes.len() - 1], "store")
            .await,
        Err("Encoding".into())
    );
    let elsewhere = verifier.verify(
        &bytes,
        "https://other.example",
        host.get("store").unchecked_into(),
        None,
    );
    assert_eq!(settle(elsewhere).await, Err("InvalidRequest".into()));
    // Another request of the same verifier has another challenge.
    let other = created(&issued);
    assert_eq!(
        host.verify(&other, &bytes, "store").await,
        Err("Encoding".into())
    );
    assert_eq!(
        host.stored(),
        0.0,
        "a refused presentation spent a challenge"
    );

    // Every store answer except acceptance refuses, and hides the result.
    for (store, error) in [
        ("() => undefined", "Store"),
        ("() => true", "Store"),
        ("() => { throw new Error('disk'); }", "Store"),
        ("async () => { throw new Error('disk'); }", "Store"),
        ("async () => 'replay'", "Replay"),
        ("() => 'window'", "Window"),
    ] {
        let outcome = verifier.verify(&bytes, DOMAIN, function(store).unchecked_into(), None);
        assert_eq!(settle(outcome).await, Err(error.into()), "{store}");
    }
    host.at(91.0);
    assert_eq!(
        host.verify(&verifier, &bytes, "store").await,
        Err("Window".into())
    );
    host.at(7.0);
    let accepted = host.verify(&verifier, &bytes, "later").await.unwrap();
    assert_eq!(accepted["answer"], true);
    assert_eq!(
        accepted["session"],
        "uAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwM"
    );
    for verifier in [&verifier, &restored(&issued, &carrier)] {
        assert_eq!(
            host.verify(verifier, &bytes, "store").await,
            Err("Replay".into())
        );
    }
    assert_eq!(host.stored(), 1.0);
    forget_keys();
}

#[wasm_bindgen_test]
fn every_holder_failure_is_the_same_refusal() {
    let host = Host::new();
    let issued = issue(false);
    let carrier = created(&issued).carrier();
    let issuers = issued.issuers();
    let request = HolderRequest::read(&carrier, &issuers)
        .map_err(message)
        .unwrap();
    let wallet = wallet(&issued);
    // Each case below changes one thing about this call.
    assert!(Present::new(&host).run(&request, &wallet).is_ok());
    type Change = fn(&mut Present);
    let cases: [(&str, Change); 13] = [
        ("no floor", |p| p.min_registry = 0),
        ("floor", |p| p.min_registry = 5),
        ("origin", |p| p.origin = "https://other.example"),
        ("absent credential", |p| p.selection = vec![1]),
        ("no credential", |p| p.selection = vec![]),
        ("too many", |p| p.selection = vec![0, 0]),
        ("late", |p| p.at = 5.0),
        ("fraction", |p| p.at = 6.5),
        ("not a time", |p| p.at = f64::NAN),
        ("outside the window", |p| p.at = 91.0),
        ("broken clock", |p| {
            p.clock = Object::new().unchecked_into();
        }),
        ("declined", |p| p.consent = function("() => 1")),
        ("undecided", |p| {
            p.consent = function("() => { throw new Error('closed'); }");
        }),
    ];
    for (name, change) in cases {
        let mut p = Present::new(&host);
        change(&mut p);
        assert_eq!(p.run(&request, &wallet), Err("Refused".into()), "{name}");
    }
    // An early wakeup misses the release second.
    let mut p = Present::new(&host);
    p.clock = function("{ now: () => 5, waitUntil: async () => {} }").unchecked_into();
    assert_eq!(p.run(&request, &wallet), Err("Refused".into()));

    let mut changed = carrier.clone();
    let at = changed.len() / 2;
    changed[at] ^= 1;
    for (carrier, issuers) in [
        (&changed, &*issuers),
        (&carrier, "[]"),
        (&carrier, "not JSON"),
    ] {
        let error = HolderRequest::read(carrier, issuers).err().map(message);
        assert_eq!(error.as_deref(), Some("Refused"));
    }
}

#[wasm_bindgen_test]
async fn holder_binding_status_and_pinned_lists() {
    let host = Host::new();
    let issued = issue(true);
    let purposes = || vec!["revocation".to_owned()];
    let digest = status_snapshot_digest(LIST, purposes(), &STATUS, BITS)
        .map_err(message)
        .unwrap();
    let url = "https://registry.example/issuers";
    let content = pin_issuers(url.into(), &issued.issuers())
        .map_err(message)
        .unwrap();
    let mut template = issued.template();
    template.as_object_mut().unwrap().remove("issuers");
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let encoded = format!("u{}", URL_SAFE_NO_PAD.encode(&content));
    template["trustList"] = serde_json::json!({"url": url, "content": encoded});
    template["checks"] = checks(&digest);
    let mut small = template.clone();
    small["maxBytes"] = 1.into();
    let report = explain_template(&small.to_string())
        .map_err(message)
        .unwrap();
    let report: serde_json::Value = serde_json::from_str(&report).unwrap();
    assert!(report["firstFailure"]
        .as_str()
        .unwrap()
        .starts_with("presentation bytes"));
    let template = template.to_string();
    let preview = explain_template(&template).map_err(message).unwrap();
    let created = VerifierRequest::create(&template, &SESSION)
        .map_err(message)
        .unwrap();
    let carrier = created.carrier();
    let request = HolderRequest::read_pinned(&carrier, content.clone())
        .map_err(message)
        .unwrap();
    assert_eq!(preview, request.explain());

    let mut wallet = wallet(&issued);
    // Each missing private input refuses like any other failure.
    let refused = Err("Refused".into());
    assert_eq!(Present::new(&host).run(&request, &wallet), refused);
    wallet
        .add_holder_secret(SEED.to_vec())
        .map_err(message)
        .unwrap();
    assert_eq!(Present::new(&host).run(&request, &wallet), refused);
    wallet
        .add_status_snapshot(LIST, purposes(), &STATUS, BITS)
        .map_err(message)
        .unwrap();
    let bytes = Present::new(&host).run(&request, &wallet).unwrap();

    let verifier = VerifierRequest::restore_pinned(&carrier, content, &SESSION)
        .map_err(message)
        .unwrap();
    let accepted = host.verify(&verifier, &bytes, "store").await.unwrap();
    assert_eq!(accepted["answer"], true);
    let holder = holder_multikey(SEED.to_vec()).map_err(message).unwrap();
    assert!(issued.credential.document.contains(&holder));
    assert!(holder_multikey(vec![9; 31]).is_err());
}

#[wasm_bindgen_test]
async fn conditions_signed_lists_and_pseudonyms() {
    let host = Host::new();
    let issued = issue_for(NUMERIC_SCHEMA, true);
    let list = vec![0; SIGNED_BITS as usize / 8];
    let template = issued.scoped(&issued.summary(&list)).to_string();
    let create = || {
        VerifierRequest::create(&template, &SESSION)
            .map_err(message)
            .unwrap()
    };
    let verifier = create();
    let request = HolderRequest::read(&verifier.carrier(), &issued.issuers())
        .map_err(message)
        .unwrap();
    let report: serde_json::Value = serde_json::from_str(&request.explain()).unwrap();
    assert_eq!(report["conditions"], serde_json::json!(["short-iri"]));

    let mut wallet = wallet(&issued);
    wallet
        .add_holder_secret(SEED.to_vec())
        .map_err(message)
        .unwrap();
    wallet
        .add_status_snapshot(LIST, vec!["revocation".into()], &list, SIGNED_BITS)
        .map_err(message)
        .unwrap();
    let present = |request: &HolderRequest, options: &str| {
        let mut p = Present::new(&host);
        p.options = Some(function(options).unchecked_into());
        p.run(request, &wallet)
    };
    // The holder allows nothing by default, and a use number is a number.
    let refused = Err("Refused".to_owned());
    assert_eq!(Present::new(&host).run(&request, &wallet), refused);
    for options in [
        "{}",
        "{ chooseUse: () => 0 }",
        "{ allowConditions: true }",
        "{ allowConditions: 1, chooseUse: () => 0 }",
        "{ allowConditions: true, chooseUse: 0 }",
        "{ allowConditions: true, chooseUse: () => undefined }",
        "{ allowConditions: true, chooseUse: () => 2 }",
        "{ allowConditions: true, chooseUse: () => 0.5 }",
        "{ allowConditions: true, chooseUse: () => { throw new Error('none left'); } }",
        "{ allowConditions: true, get chooseUse() { throw new Error('closed'); } }",
    ] {
        assert_eq!(present(&request, options), refused, "{options}");
    }
    let first = r#"{ allowConditions: true, chooseUse: (domain, label, uses) =>
        domain === "https://shop.example" && label === "vote-2027-03" && uses === 2 ? 0 : 9 }"#;
    let bytes = present(&request, first).unwrap();
    let shown = js_sys::Array::from(&host.get("shown"));
    let shown: serde_json::Value =
        serde_json::from_str(&shown.get(0).as_string().unwrap()).unwrap();

    // A store for challenges alone never hears of the pseudonym.
    assert_eq!(
        host.verify(&verifier, &bytes, "store").await,
        Err("UnsupportedChecks".into())
    );
    assert_eq!(host.stored(), 0.0);
    let accepted = host.pair(&verifier, &bytes).await.unwrap();
    assert_eq!(accepted["answer"], true);
    assert_eq!(accepted["conditions"], report["conditions"]);
    assert_eq!(accepted["pseudonym"].as_str().unwrap().len(), 44);
    for member in ["answer", "conditions", "pseudonym", "select"] {
        assert_eq!(accepted[member], shown[member], "{member}");
    }
    assert_eq!(host.pair(&verifier, &bytes).await, Err("Replay".into()));

    // The same use in another request, and the next one.
    let verifier = create();
    let request = HolderRequest::read(&verifier.carrier(), &issued.issuers())
        .map_err(message)
        .unwrap();
    let bytes = present(&request, first).unwrap();
    assert_eq!(host.pair(&verifier, &bytes).await, Err("Replay".into()));
    let bytes = present(&request, "{ allowConditions: true, chooseUse: () => 1 }").unwrap();
    let next = host.pair(&verifier, &bytes).await.unwrap();
    assert_ne!(next["pseudonym"], accepted["pseudonym"]);
    assert_eq!(host.stored(), 2.0);
    forget_keys();
}

/// All three parties in JavaScript: nothing here comes from a native issuer.
#[wasm_bindgen_test]
async fn credentials_issued_in_javascript_answer_a_request() {
    let host = Host::new();
    let documents = |dob: &str| vec![common::document(false).replace("2009-05-23", dob)];
    let issue = |seed: u8, dob: &str| -> serde_json::Value {
        let issued = issue_credentials("LICENCE3", "urn:key:1", vec![seed; 32], documents(dob));
        serde_json::from_str(&issued.map_err(message).unwrap()).unwrap()
    };
    let refused = issue_credentials(
        "LICENCE3",
        "urn:key:1",
        vec![1; 31],
        documents("2001-01-01"),
    );
    assert_eq!(refused.map_err(message), Err("Encoding".into()));
    for (dob, answer) in [("2001-01-01", true), ("2019-01-01", false)] {
        let issued = issue(7, dob);
        let issuers = issued["issuers"].as_str().unwrap();
        let mut template = common::issue(false).template();
        template["issuers"] = serde_json::from_str(issuers).unwrap();
        let verifier = VerifierRequest::create(&template.to_string(), &SESSION)
            .map_err(message)
            .unwrap();
        let request = HolderRequest::read(&verifier.carrier(), issuers)
            .map_err(message)
            .unwrap();
        let present = |issued: &serde_json::Value| {
            let mut wallet = Wallet::new();
            let text = |name: &str| issued["credentials"][0][name].as_str().unwrap().to_owned();
            wallet
                .import_credential(&text("credential"), &text("registration"))
                .map_err(message)
                .unwrap();
            let mut p = Present::new(&host);
            p.min_registry = 1;
            p.run(&request, &wallet)
        };
        // The same document from a key that the verifier does not trust.
        assert_eq!(present(&issue(8, dob)), Err("Refused".into()));
        let bytes = present(&issued).unwrap();
        let accepted = host.verify(&verifier, &bytes, "store").await.unwrap();
        assert_eq!(accepted["answer"], answer, "{dob}");
    }
}

/// Second step of three. `examples/cross.rs` makes the request and a native
/// presentation first, and checks the presentation written here afterwards.
#[wasm_bindgen_test]
#[ignore]
async fn proofs_cross_between_native_and_wasm() {
    let file = |write: bool| {
        function(if write {
            "(name, bytes) => process.getBuiltinModule('fs').writeFileSync(`${process.env.SPARQ_PQ_CROSS}/${name}`, bytes)"
        } else {
            "(name) => new Uint8Array(process.getBuiltinModule('fs').readFileSync(`${process.env.SPARQ_PQ_CROSS}/${name}`))"
        })
        .unchecked_into::<js_sys::Function>()
    };
    let read = |name: &str| {
        let bytes = file(false).call1(&JsValue::NULL, &name.into()).unwrap();
        bytes.unchecked_into::<js_sys::Uint8Array>().to_vec()
    };
    let host = Host::new();
    let issued = issue(false);
    let carrier = read("request.json");
    // The issuer's output is the same bytes on both platforms.
    assert_eq!(read("issuers.json"), issued.issuers().into_bytes());
    let verifier = restored(&issued, &carrier);
    let accepted = host.verify(&verifier, &read("native.json"), "store").await;
    assert_eq!(accepted.unwrap()["answer"], true);

    let request = HolderRequest::read(&carrier, &issued.issuers())
        .map_err(message)
        .unwrap();
    let bytes = Present::new(&host).run(&request, &wallet(&issued)).unwrap();
    let bytes = js_sys::Uint8Array::from(&bytes[..]);
    file(true)
        .call2(&JsValue::NULL, &"wasm.json".into(), &bytes)
        .unwrap();
}
