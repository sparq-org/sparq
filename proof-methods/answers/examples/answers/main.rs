//! Synthetic comparison. Each row is an independent verifier experiment.
mod scenario;
use scenario::*;
use sparq_zk_answers::*;
use sparq_zk_query::request::SignatureMode;

fn main() {
    let mut args = std::env::args_os().skip(1);
    let crs = args
        .next()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("sparq_noir_query_crs"));
    let host = args.next().map(std::path::PathBuf::from);
    let image = args.next().map_or_else(example_image, |path| {
        image_pin(std::fs::File::open(path).expect("read approved image pin"))
    });
    let helper = host.clone().unwrap_or_else(|| {
        std::env::current_exe()
            .unwrap()
            .with_file_name("answer_receipt")
    });
    let vm = VM_SUITES.map(|suite| ZkVm::new(image, &helper).with_suite(suite));
    let dev = VM_SUITES.map(|suite| ZkVm::development().with_suite(suite));
    let tmp = tempfile::tempdir().unwrap();
    let compiler = compiler(tmp.path(), &crs);
    let (wallet, keys) = bank();
    println!(
        "Research demo, unaudited. Independent verifier stores per row. Development replay discloses all credentials."
    );
    for (name, q) in [
        (
            "Q1 · any returned payment in the complete June–August 2026 record?",
            Q1,
        ),
        ("Positive · any amount above 1300?", POSITIVE),
        ("SELECT · payment amounts", AMOUNTS),
    ] {
        println!(
            "\n{name}\n{:<52} {:<30} {:<10} {:<36} {:>9}  learned",
            "method", "cryptosuite", "result", "decision", "bytes"
        );
        let merkle = Circuit::prepare(&compiler, q, BOUNDS, SignatureMode::Hidden);
        let circuit = Circuit::prepare_ecdsa(&compiler, q, BOUNDS, SignatureMode::Hidden, BYTES);
        let indexed = Circuit::prepare_with_profile(
            &compiler,
            q,
            BOUNDS,
            SignatureMode::Hidden,
            indexed_profile(q),
        );
        let mut methods = DISCLOSURE_METHODS.to_vec();
        for method in &vm {
            methods.push(method);
        }
        if host.is_none() {
            for method in &dev {
                methods.push(method);
            }
        }
        for method in [&merkle, &circuit, &indexed].into_iter().flatten() {
            methods.push(method);
        }
        let mut iris = std::collections::BTreeSet::from([
            sparq_zk_query::request::METHOD,
            sparq_zk_query::request::INDEXED_METHOD,
        ]);
        iris.extend(methods.iter().map(|m| m.declaration().iri));
        let offers: Vec<_> = keys
            .iter()
            .map(|issuer| {
                let offered = for_suite(&methods, issuer.key.suite());
                (request(q, &keys, &offered), offered)
            })
            .collect();
        for iri in iris {
            for (issuer, (req, offered)) in keys.iter().zip(&offers) {
                let suite = issuer.key.suite();
                let Some(&method) = offered.iter().find(|m| m.declaration().iri == iri) else {
                    let error = match (&issuer.key, iri) {
                        (Key::Schnorr(_), sparq_zk_query::request::METHOD) => merkle.as_ref().err(),
                        (Key::IndexedSchnorr(_), sparq_zk_query::request::INDEXED_METHOD) => {
                            indexed.as_ref().err()
                        }
                        (Key::P256Rdfc(_), sparq_zk_query::request::METHOD) => {
                            circuit.as_ref().err()
                        }
                        _ => None,
                    };
                    let reason =
                        error.map_or_else(|| "UnsupportedCryptosuite".into(), |e| format!("{e:?}"));
                    println!(
                        "{iri:<52} {suite:<30} {:<10} {:<36} {:>9}  -",
                        "-",
                        format!("refused {reason}"),
                        0
                    );
                    continue;
                };
                let (result, decision, bytes, learned) =
                    match prove(method, req, &wallet, &options()) {
                        Err(e) => ("-".into(), format!("refused {e:?}"), 0, "-"),
                        Ok(p) => {
                            let encoded = p.encode();
                            let decision =
                                match verify(method, req, &encoded, &verifier(&Store::default())) {
                                    Ok(checked) => format!("accepted {:?}", checked.result_kind),
                                    Err(e) => format!("refused {e:?}"),
                                };
                            let learned = match method.declaration().disclosure {
                                Disclosure::Credentials => "credentials",
                                Disclosure::OnlyResult => "only R",
                                Disclosure::ResultAndConditions => {
                                    "R and the named data conditions"
                                }
                                Disclosure::Signatures => "R and signatures",
                                Disclosure::MatchingStatements => "disclosed statements",
                                Disclosure::MaskedStatements => "masked statements and bounds",
                                Disclosure::OpenedScans => "R, distinct issuers, run limit",
                                Disclosure::SignaturesAndOpenedScans => {
                                    "R, signatures, distinct issuers, run limit"
                                }
                            };
                            (format!("{:?}", p.result), decision, encoded.len(), learned)
                        }
                    };
                println!("{iri:<52} {suite:<30} {result:<10} {decision:<36} {bytes:>9}  {learned}");
            }
        }
    }
}
