//! Exercise the public carrier, including verifier-side answer decoding.
//! Run explicitly with --ignored. The library test checks the same generated
//! cases against the local matrices without creating setup artifacts.
mod differential;

use sparq_zk_exact::{
    service::{AcceptOnce, ReleaseClock, ReleaseSlot, StoredRequest},
    Checks, Digest, Error, HolderCache, Imported, Inputs, Issuer, Plan, Request, Select, Setup,
};
use std::{cell::Cell, time::Instant};

struct Clock(Cell<u64>);
impl ReleaseClock for Clock {
    fn now(&self) -> u64 {
        self.0.get()
    }
    fn wait_until(&self, second: u64) {
        self.0.set(second)
    }
}

#[derive(Default)]
struct Store(Cell<Option<Digest>>);
impl AcceptOnce for Store {
    fn accept_once(&self, challenge: Digest, from: u64, until: u64) -> sparq_zk_exact::Result<()> {
        assert!((from..=until).contains(&2));
        if self.0.replace(Some(challenge)).is_some() {
            return Err(Error::Replay);
        }
        Ok(())
    }
}

#[test]
#[ignore = "generates setup artifacts and real presentations"]
fn verified_answers() {
    differential::run(2, |req, _, wallet| {
        let setup = Setup::generate_for(req).unwrap();
        let verifier = setup.verifier().unwrap();
        let approved = HolderCache::default()
            .prefetch(verifier.digest(), &setup.encode())
            .unwrap();
        let stored = StoredRequest::create(req.clone(), &verifier, [7; 32]).unwrap();
        let received = StoredRequest::read(stored.bytes(), req.issuers.clone(), &approved).unwrap();
        let start = Instant::now();
        let inputs = Inputs {
            allow_conditions: true,
            ..Default::default()
        };
        let select = |_: &Request| Some((0..wallet.len()).collect());
        let presentation = received.present_many(
            &approved,
            &req.domain,
            wallet,
            &inputs,
            ReleaseSlot {
                at: 2,
                clock: &Clock(Cell::new(1)),
                consent: &|r, e| e.conditions == r.checks.conditions,
            },
            select,
        );
        if presentation == Err(Error::Refused) {
            // Check the local reason before counting a scheduled refusal.
            let err = approved
                .prove_many(
                    received.request(),
                    &req.domain,
                    wallet,
                    &inputs,
                    select,
                    |_, _| true,
                )
                .err()
                .unwrap();
            assert!(
                matches!(
                    err,
                    Error::OutsideConditions(_) | Error::TooManyRows | Error::Capacity
                ),
                "{err:?}"
            );
            return None;
        }
        let bytes = presentation.unwrap();
        let holder = start.elapsed();
        let store = Store::default();
        let start = Instant::now();
        let answer = stored
            .verify(&verifier, &bytes, &req.domain, &store)
            .unwrap();
        eprintln!(
            "holder={holder:?} verifier={:?} bytes={}",
            start.elapsed(),
            bytes.len()
        );
        assert_eq!(store.0.get(), Some(stored.request().challenge));
        assert_eq!(answer.session, [7; 32]);
        assert_eq!(answer.conditions, req.checks.conditions);
        assert_eq!(
            stored.verify(&verifier, &bytes, &req.domain, &store),
            Err(Error::Replay)
        );
        Some((answer.answer, answer.select))
    });
}
