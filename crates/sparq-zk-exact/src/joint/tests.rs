use super::*;
use crate::{
    tests::bags::{payments, req},
    HolderCache, Setup,
};

const LINKED: &str = "ASK { ?s :account ?a . ?t :account ?a . ?t :amount ?v FILTER(?v > 1300) }";
const SUM: &str = "SELECT (SUM(?v) AS ?t) { GRAPH ?g { ?s :amount ?v } }";

fn approve(q: &str, slots: u8) -> (Request, Approved) {
    let mut r = req(q, slots);
    r.issuers = (1..=4).map(crate::tests::issuer).collect();
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let key = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    (r, key)
}

/// Run one party per thread. Each result is that party's own.
fn run(
    session: &Session<'_>,
    digests: &[Digest],
    pieces: &[[Zeroizing<Vec<u8>>; 3]],
    links: [impl Link + Send; 3],
) -> [Result<(Evidence, Traffic)>; 3] {
    std::thread::scope(|s| {
        let threads: Vec<_> = links
            .into_iter()
            .enumerate()
            .map(|(id, mut link)| {
                let mine: Vec<_> = pieces.iter().map(|p| p[id].clone()).collect();
                s.spawn(move || session.compute(id, digests, &mine, &mut link))
            })
            .collect();
        let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        results.try_into().ok().unwrap()
    })
}

fn agree(q: &str, slots: u8, wallet: &[Imported]) -> Evidence {
    let (r, key) = approve(q, slots);
    let inputs = Inputs::default();
    let all = |_: &Request| Some((0..wallet.len()).collect());
    let single = key
        .prove_many(&r, &r.domain, wallet, &inputs, all, |_, _| true)
        .unwrap();
    let session = key.joint(&r, &r.domain).unwrap();
    let digests: Vec<_> = wallet.iter().map(Imported::digest).collect();
    let pieces: Vec<_> = wallet
        .iter()
        .enumerate()
        .map(|(i, c)| session.contribute(&digests, i, c).unwrap())
        .collect();
    let start = std::time::Instant::now();
    let [a, b, c] = run(&session, &digests, &pieces, Local::trio()).map(Result::unwrap);
    println!("{q}: {:?} {:?}", a.1, start.elapsed());
    for (e, _) in [&a, &b, &c] {
        assert_eq!(e.proof, a.0.proof);
        assert_eq!(e.answer, single.answer);
        assert_eq!(e.select, single.select);
        assert_ne!(e.commitment, single.commitment);
        key.verifier.verify(&r, e).unwrap();
    }
    a.0
}

fn wallet(masks: &[u8]) -> Vec<Imported> {
    (1..)
        .zip(masks)
        .map(|(i, &mask)| Imported::import(&payments(i, mask)).unwrap())
        .collect()
}

#[test]
fn three_holders_get_the_sum_of_a_single_holder() {
    let e = agree(SUM, 3, &wallet(&[1, 2, 4]));
    assert_eq!(e.select.unwrap().rows[0][0].as_ref().unwrap().to_string(), "x");
}
#[test]
fn a_join_across_holders() {
    assert!(agree(LINKED, 3, &wallet(&[1, 2, 4])).answer);
}
