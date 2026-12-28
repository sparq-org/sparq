//! Runs the MPC engine on the credentials of two flatmates, and writes what each has to prove.
//!
//! ```text
//! flatmates FOLDER
//! ```
//!
//! Each flatmate holds a tenancy application and a payslip. Three computing parties learn whether the
//! pay of the applicants together is above a threshold. The new folder gets one file for each
//! flatmate, for `prove_mpc_input` in `zk/sparql-evaluator/host`: the commitments that the parties
//! agreed on, and the witness, which is private to the holder. The issuer, the credentials and the
//! data are synthetic.

#[path = "../tests/support/mod.rs"]
mod support;

use sparq_core::Graph;
use sparq_mpc::three_party::sparql::{Limits, SumQuery};
use sparq_mpc::three_party::{
    Opening, Outcome, Party, Plan, connect_holder, connect_party, run, share_rows_with_openings,
};
use sparq_mpc_input::Witness;
use sparq_mpc_proved_input::statement;
use sparq_proved_evaluator_model::authenticated_rdf as auth;
use std::error::Error;
use std::net::TcpListener;
use std::path::Path;
use std::time::Duration;
use support::{INTEGER, issue, nquads, request};

/// How long a program waits for another.
const WAIT: Duration = Duration::from_secs(60);

const QUERY: &str = "SELECT (SUM(?v) > 50000 AS ?ok) WHERE {
  { SELECT DISTINCT ?p WHERE { GRAPH ?m { ?p <urn:applies> <urn:flat> } } }
  GRAPH ?w { ?p <urn:pay> ?v }
}";

fn main() -> Result<(), Box<dyn Error>> {
    let folder = std::env::args().nth(1).ok_or("usage: flatmates FOLDER")?;
    let folder = Path::new(&folder);
    std::fs::create_dir(folder)?;
    let credentials: Vec<Vec<auth::SignedCredential>> = [("ann", 28_000), ("bob", 31_000)]
        .iter()
        .enumerate()
        .map(|(h, (person, pay))| {
            let applies = format!("<urn:{person}> <urn:applies> <urn:flat> .\n");
            let pay = format!("<urn:{person}> <urn:pay> \"{pay}\"^^<{INTEGER}> .\n");
            vec![issue(2 * h, &applies), issue(2 * h + 1, &pay)]
        })
        .collect();
    let query = SumQuery::parse(QUERY)?;
    let limits = Limits {
        fact_rows: vec![4; 2],
        register_rows: vec![vec![4; 2]],
        max_value: 1_000_000,
        groups: vec![],
    };
    // In a real run the identifier comes from random numbers of all programs, see `Plan::new`.
    let id = random()?;
    let plan = query.plan(&limits, id)?;
    let statements = (0..2)
        .map(|holder| statement(&query, &limits, &plan, holder))
        .collect::<Result<Vec<_>, _>>()?;
    let (outcomes, openings) = run_all(&query, &limits, &plan, &credentials)?;
    println!("{:?}", outcomes[0].answer);
    for (holder, (statement, openings)) in statements.into_iter().zip(openings).enumerate() {
        let witness = Witness {
            credentials: auth::Witness {
                request: request(statement.query.clone(), id),
                dataset: auth::PrivateCredentials {
                    credentials: credentials[holder].clone(),
                    salt: random()?,
                },
            },
            statement,
            openings: openings
                .into_iter()
                .map(|o| sparq_mpc_input::Opening {
                    salts: o.salts,
                    parts: o.parts,
                })
                .collect(),
        };
        let file = std::fs::File::create_new(folder.join(format!("holder-{holder}.json")))?;
        serde_json::to_writer(file, &(&outcomes[0].commitments[holder], &witness))?;
    }
    Ok(())
}

fn random() -> Result<[u8; 32], getrandom::Error> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)?;
    Ok(bytes)
}

type Shared = (Vec<Outcome>, Vec<Vec<Opening>>);

/// Every program of the run as a thread, over TCP on this machine.
fn run_all(
    query: &SumQuery,
    limits: &Limits,
    plan: &Plan,
    credentials: &[Vec<auth::SignedCredential>],
) -> Result<Shared, Box<dyn Error>> {
    let listeners = [(); 3].map(|()| TcpListener::bind("127.0.0.1:0").expect("a free port"));
    let at = listeners
        .each_ref()
        .map(|l| l.local_addr().expect("an address").to_string());
    let at = &at;
    std::thread::scope(|scope| {
        let parties: Vec<_> = listeners
            .iter()
            .enumerate()
            .map(|(id, listener)| {
                scope.spawn(move || {
                    let mut links =
                        connect_party(id, listener, &at[(id + 1) % 3], plan.holders(), WAIT)?;
                    let mut party = Party::connect(id, links.next, links.previous, plan.digest())?;
                    let outcome = run(&mut party, plan, &mut links.holders)?;
                    party.finish()?;
                    Ok::<_, sparq_mpc::partial::MpcError>(outcome)
                })
            })
            .collect();
        let mut openings = vec![];
        for (holder, credentials) in credentials.iter().enumerate() {
            let data = Graph::load_dataset(&nquads(credentials), "nquads")?;
            let rows = query.rows(&data, limits)?;
            let mut links = connect_holder(holder, [&at[0], &at[1], &at[2]], WAIT)?;
            openings.push(share_rows_with_openings(plan, holder, &rows, &mut links)?.1);
            for link in links {
                link.finish()?;
            }
        }
        let mut outcomes = vec![];
        for party in parties {
            outcomes.push(party.join().map_err(|_| "a party panicked")??);
        }
        Ok((outcomes, openings))
    })
}
