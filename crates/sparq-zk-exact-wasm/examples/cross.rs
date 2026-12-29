//! Native side of the cross-platform check, in three steps over one
//! directory:
//!
//! 1. `cross write DIR` makes a request and a native presentation, and the
//!    issuer's output for `tests/js`.
//! 2. The ignored test in `tests/node.rs` verifies that presentation on
//!    wasm32 and writes its own, with `SPARQ_PQ_CROSS=DIR`.
//! 3. `cross check DIR` verifies the wasm32 presentation natively.
#[path = "../tests/common/mod.rs"]
mod common;
use common::{checks, issue, BITS, DOMAIN, LIST, SEED, SESSION, STATUS};
use serde_json::{json, Value};
use sparq_zk_exact::{
    service::{AcceptOnce, ReleaseClock, ReleaseSlot, StoredRequest},
    Digest, Error, Imported, Inputs,
};
use sparq_zk_exact_wasm::wire;
use std::{cell::Cell, fs, path::PathBuf};

struct Clock(Cell<u64>);
impl ReleaseClock for Clock {
    fn now(&self) -> u64 {
        self.0.get()
    }
    fn wait_until(&self, second: u64) {
        self.0.set(second);
    }
}

/// One verification per run needs no replay state.
struct Once;
impl AcceptOnce for Once {
    fn accept_once(&self, _: Digest, _: u64, _: u64) -> Result<(), Error> {
        Ok(())
    }
}

/// The issuer's output and a request template, without and with every check.
/// The accepted status digest is left for JavaScript to fill in.
fn cases() -> Value {
    let case = |checked: bool| {
        let issued = issue(checked);
        let mut template = issued.template();
        if checked {
            template["checks"] = checks("");
        }
        json!({
            "template": template,
            "issuers": issued.issuers(),
            "credential": issued.credential(),
            "registration": issued.registration(),
            "seed": checked.then_some(SEED),
            "status": checked.then(|| json!({
                "url": LIST, "purposes": ["revocation"], "list": STATUS, "bits": BITS,
            })),
        })
    };
    json!([case(false), case(true)])
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(step), Some(dir)) = (args.next(), args.next().map(PathBuf::from)) else {
        panic!("usage: cross write|check DIR");
    };
    let issued = issue(false);
    let issuers = wire::decode_issuers(&issued.issuers()).unwrap();
    match step.as_str() {
        "write" => {
            let template = wire::decode_template(&issued.template().to_string()).unwrap();
            let request = StoredRequest::create_pq(template, SESSION).unwrap();
            let wallet =
                [
                    Imported::import_registry(&issued.credential, &issued.root, &issued.membership)
                        .unwrap(),
                ];
            let slot = ReleaseSlot {
                at: 6,
                clock: &Clock(Cell::new(5)),
                consent: &|_, _| true,
            };
            let inputs = Inputs {
                min_registry: 4,
                ..Inputs::default()
            };
            let bytes = StoredRequest::read_pq(request.bytes(), issuers)
                .unwrap()
                .present_pq(DOMAIN, &wallet, &inputs, slot, |_| Some(vec![0]))
                .unwrap();
            fs::write(dir.join("request.json"), request.bytes()).unwrap();
            fs::write(dir.join("issuers.json"), issued.issuers()).unwrap();
            fs::write(dir.join("native.json"), bytes).unwrap();
            fs::write(dir.join("cases.json"), cases().to_string()).unwrap();
        }
        "check" => {
            let carrier = fs::read(dir.join("request.json")).unwrap();
            let bytes = fs::read(dir.join("wasm.json")).unwrap();
            let request = StoredRequest::restore_pq(&carrier, issuers, SESSION).unwrap();
            let accepted = request.verify_pq(&bytes, DOMAIN, &Once).unwrap();
            assert!(accepted.answer);
            println!("the wasm32 presentation verifies natively");
        }
        _ => panic!("unknown step {step}"),
    }
}
