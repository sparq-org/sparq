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
    ] {
        println!(
            "\n{name}\n{:<52} {:<30} {:<10} {:<36} {:>9}  learned",
            "method", "cryptosuite", "result", "decision", "bytes"
        );
        let circuit = Circuit::prepare(&compiler, q, BOUNDS, SignatureMode::Hidden);
        let indexed = Circuit::prepare_with_profile(
            &compiler,
            q,
            BOUNDS,
            SignatureMode::Hidden,
            indexed_profile(q),
        );
        let mut methods = DISCLOSURE_METHODS.to_vec();
        match &indexed {
            Ok(method) => methods.push(method),
            Err(e) => println!("indexed circuit refused {e:?}"),
        }
        for method in &vm {
            methods.push(method);
        }
        if host.is_none() {
            for method in &dev {
                methods.push(method);
            }
        }
        if let Ok(method) = &circuit {
            methods.push(method);
        }
        let req = request(q, &keys, &methods);
        let mut iris = std::collections::BTreeSet::from([sparq_zk_query::request::METHOD]);
        iris.extend(req.methods.iter().map(|d| d.iri));
        for iri in iris {
            for issuer in &keys {
                let suite = issuer.key.suite();
                let method = methods
                    .iter()
                    .zip(&req.methods)
                    .find(|(_, d)| d.iri == iri && d.suite == suite)
                    .map(|(method, _)| *method);
                let Some(method) = method else {
                    let reason = match &circuit {
                        Err(e)
                            if iri == sparq_zk_query::request::METHOD
                                && matches!(issuer.key, Key::Schnorr(_)) =>
                        {
                            format!("{e:?}")
                        }
                        _ => "UnsupportedCryptosuite".into(),
                    };
                    println!(
                        "{iri:<52} {suite:<30} {:<10} {:<36} {:>9}  -",
                        "-",
                        format!("refused {reason}"),
                        0
                    );
                    continue;
                };
                let (result, decision, bytes, learned) =
                    match prove(method, &req, &wallet, &options()) {
                        Err(e) => ("-".into(), format!("refused {e:?}"), 0, "-"),
                        Ok(p) => {
                            let encoded = p.encode();
                            let decision = match verify(
                                method,
                                &req,
                                &encoded,
                                &verifier(&Store::default()),
                            ) {
                                Ok(checked) => format!("accepted {:?}", checked.result_kind),
                                Err(e) => format!("refused {e:?}"),
                            };
                            let learned = match method.declaration().disclosure {
                                Disclosure::Credentials => "credentials",
                                Disclosure::OnlyResult => "only R",
                                Disclosure::Signatures => "R and signatures",
                                Disclosure::MatchingStatements => "disclosed statements",
                                Disclosure::MaskedStatements => "masked statements and bounds",
                            };
                            (format!("{:?}", p.result), decision, encoded.len(), learned)
                        }
                    };
                println!("{iri:<52} {suite:<30} {result:<10} {decision:<36} {bytes:>9}  {learned}");
            }
        }
    }
}
