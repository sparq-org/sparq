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
    let image = args.next().map_or(IMAGE, |path| {
        #[derive(serde::Deserialize)]
        struct Pin {
            image_id: [u32; 8],
        }
        let file = std::fs::File::open(path).expect("read approved image pin");
        serde_json::from_reader::<_, Pin>(file)
            .expect("parse approved image pin")
            .image_id
    });
    let vm = ZkVm::new(
        image,
        host.clone().unwrap_or_else(|| {
            std::env::current_exe()
                .unwrap()
                .with_file_name("answer_receipt")
        }),
    );
    let dev = ZkVm::development();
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
            "\n{name}\n{:<52} {:<10} {:<36} {:>9}  learned",
            "method", "result", "decision", "bytes"
        );
        let circuit = Circuit::prepare(&compiler, q, BOUNDS, SignatureMode::Hidden);
        let indexed = Circuit::prepare_with_profile(&compiler,q,BOUNDS,SignatureMode::Hidden,indexed_profile(q));
        let mut methods = DISCLOSURE_METHODS.to_vec();
        match &indexed {
            Ok(m)=>methods.push(m),
            Err(e)=>println!("indexed circuit refused {e:?}"),
        }
        methods.push(&vm);
        if host.is_none() {
            methods.push(&dev);
        }
        match &circuit {
            Ok(m) => methods.push(m),
            Err(e) => println!(
                "{:<52} {:<10} {:<36} {:>9}  -",
                sparq_zk_query::request::METHOD,
                "-",
                format!("refused {e:?}"),
                0
            ),
        }
        let req = request(q, &keys, &methods);
        for method in methods {
            let d = method.declaration();
            let (result, decision, bytes, learned) = match prove(method, &req, &wallet, &options())
            {
                Err(e) => ("-".into(), format!("refused {e:?}"), 0, "-"),
                Ok(p) => {
                    let encoded = p.encode();
                    let decision =
                        match verify(method, &req, &encoded, &verifier(&Store::default())) {
                            Ok(_) => "accepted".into(),
                            Err(e) => format!("refused {e:?}"),
                        };
                    let learned = match d.disclosure {
                        Disclosure::Credentials => "credentials",
                        Disclosure::OnlyResult => "only R",
                        Disclosure::Signatures => "R and signatures",
                        Disclosure::MatchingStatements => "disclosed statements",
                        Disclosure::MaskedStatements => "masked statements and bounds",
                    };
                    (format!("{:?}", p.result), decision, encoded.len(), learned)
                }
            };
            println!(
                "{:<52} {:<10} {:<36} {:>9}  {learned}",
                d.iri, result, decision, bytes
            );
        }
    }
}
