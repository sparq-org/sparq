//! What JavaScript gets to see of results, as JSON.

use serde_json::{json, Value};
use sparq_crdt::CanonicalQuad;
use sparq_e2ee_ng::broker_protocol::ErrorCode;
use sparq_e2ee_ng::ids::CommitId;
use sparq_e2ee_sync::{Client, Error, Gaps, LostWrite, SnapshotCheck, Store, SyncReport};
use sparq_engine::{query_json_with_budget, QueryBudget};
use std::collections::BTreeMap;

/// An id in full, in hexadecimal digits.
pub(crate) fn hex(id: &[u8; 32]) -> String {
    id.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn list<'a>(ids: impl IntoIterator<Item = &'a [u8; 32]>) -> Vec<String> {
    ids.into_iter().map(hex).collect()
}

fn gaps_value(gaps: &Gaps) -> Value {
    json!({
        "missing": list(gaps.missing.iter().map(|id| &id.0)),
        "skipped": list(gaps.skipped.iter().map(|id| &id.0)),
        "epochClosed": gaps.epoch_closed,
    })
}

/// Evaluate a query. `results` is a SPARQL 1.1 JSON results document.
pub(crate) fn answer<S: Store>(
    client: &Client<S>,
    sparql: &str,
    budget: &QueryBudget,
) -> Result<String, Error> {
    let at = client.frontier().ok_or(Error::NotReady)?;
    // Not `Client::query`: it does not say whether it answered `ASK`. This entry point does
    // not refuse `SERVICE` itself, but the engine in this crate can call nobody.
    let results = query_json_with_budget(client.graph(), sparql, budget).map_err(Error::Query)?;
    let epoch = at.epoch.0;
    let frontier = json!(list(at.frontier.iter().map(|id| &id.0)));
    let gaps = gaps_value(&client.gaps());
    Ok(format!(
        r#"{{"results":{results},"epoch":{epoch},"frontier":{frontier},"gaps":{gaps}}}"#
    ))
}

fn checks(snapshots: &BTreeMap<CommitId, SnapshotCheck>) -> Value {
    let checks = snapshots.iter().map(|(id, check)| {
        let commit = hex(&id.0);
        let plain = |result| json!({ "commit": commit, "result": result });
        match check {
            SnapshotCheck::Pending => plain("pending"),
            SnapshotCheck::Same => plain("same"),
            SnapshotCheck::Unusable => plain("unusable"),
            SnapshotCheck::Different { missing, added } => json!({
                "commit": commit, "result": "different", "missing": missing, "added": added,
            }),
        }
    });
    Value::from_iter(checks)
}

/// Which snapshots the client started from and has instead of older history, and what it found
/// out about others.
pub(crate) fn snapshots<S: Store>(client: &Client<S>) -> String {
    json!({
        "startedFrom": client.started_from().map(|id| hex(&id.0)),
        "prunedTo": client.pruned_to().map(|id| hex(&id.0)),
        "compared": checks(&client.snapshots()),
    })
    .to_string()
}

/// What a sync did.
pub(crate) fn report(report: &SyncReport) -> String {
    let rejected = report.rejected.iter();
    let rejected: Vec<_> = rejected
        .map(|(id, why)| json!({ "commit": hex(&id.0), "reason": why.to_string() }))
        .collect();
    let refused = report.refused.iter();
    let refused: Vec<_> = refused
        .map(|(epoch, code)| json!({ "epoch": epoch.0, "reason": reason(*code) }))
        .collect();
    json!({
        "accepted": list(report.accepted.iter().map(|id| &id.0)),
        "superseded": list(report.superseded.iter().map(|id| &id.0)),
        "rejected": rejected,
        "published": list(report.published.iter().map(|id| &id.0)),
        "refused": refused,
        "complete": report.complete,
        "gaps": gaps_value(&report.gaps),
        "wrongSnapshots": checks(&report.wrong_snapshots),
    })
    .to_string()
}

/// Edits that do not count, their quads as N-Quads lines.
pub(crate) fn lost_writes(writes: &[LostWrite]) -> String {
    let writes = writes.iter().map(|lost| {
        let lines = |quads: &[CanonicalQuad]| -> Vec<Value> {
            quads.iter().map(|q| q.as_str().into()).collect()
        };
        json!({
            "commit": hex(&lost.commit.0),
            "epoch": lost.epoch.0,
            "inserted": lines(&lost.inserted),
            "removed": lines(&lost.removed),
        })
    });
    Value::from_iter(writes).to_string()
}

fn reason(code: ErrorCode) -> String {
    kebab(&format!("{code:?}"))
}

fn kebab(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() && !out.is_empty() {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// The `code` of the error that JavaScript catches.
pub(crate) fn code(error: &Error) -> &'static str {
    match error {
        Error::ReadOnly => "read-only",
        Error::NotReady => "not-ready",
        Error::EpochClosed => "epoch-closed",
        Error::Unpublished => "unpublished",
        Error::Store(_) | Error::StoreIo(_) => "store",
        Error::Transport(_) => "transport",
        Error::Refused(_) => "refused",
        Error::Query(_) => "query",
        Error::Update(_) => "update",
        _ => "invalid",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_e2ee_ng::capability::Validity;
    use sparq_e2ee_ng::epoch::HistoryPolicy;
    use sparq_e2ee_ng::repo::Rejection;
    use sparq_e2ee_ng_broker::{Broker, BrokerConfig, MemoryTransport};
    use sparq_e2ee_sync::{BranchKeys, Connection, Invitation, MemoryStore, Settings};
    use std::collections::BTreeSet;
    use std::sync::{Arc, Mutex};

    const VALIDITY: Validity = Validity {
        not_before: 0,
        not_after: 100,
    };

    type Shared = Arc<Mutex<Broker>>;

    fn open(invitation: Invitation) -> Client<MemoryStore> {
        let Invitation { branch, access } = invitation;
        let settings = Settings {
            prune: true,
            ..Settings::default()
        };
        Client::open(MemoryStore::default(), branch, &access, settings).unwrap()
    }

    fn sync(client: &mut Client<MemoryStore>, broker: &Shared, now: u64) -> SyncReport {
        let link = MemoryTransport::connect(broker.clone(), move || now).unwrap();
        let mut connection = Connection::open(link, Default::default()).unwrap();
        client.sync(&mut connection, now).unwrap()
    }

    fn update(client: &mut Client<MemoryStore>, sparql: &str) -> String {
        let commit = client.update(sparql, &QueryBudget::unlimited()).unwrap();
        hex(&commit.unwrap().0)
    }

    fn ask(client: &Client<MemoryStore>, sparql: &str) -> Value {
        let answer = answer(client, sparql, &QueryBudget::unlimited()).unwrap();
        serde_json::from_str(&answer).unwrap()
    }

    #[test]
    fn answers_and_reports() {
        let broker = Arc::new(Mutex::new(Broker::new(BrokerConfig::default()).unwrap()));
        let keys = BranchKeys::generate(["bob"], VALIDITY).unwrap();
        let mut admin = open(keys.admin().unwrap());
        let mut bob = open(keys.writer("bob").unwrap());

        let commit = update(&mut admin, r#"INSERT DATA { <urn:a> <urn:b> "\"c\"\n" }"#);
        assert_eq!(commit.len(), 64);
        let synced: Value = serde_json::from_str(&report(&sync(&mut admin, &broker, 1))).unwrap();
        let nothing = json!({ "missing": [], "skipped": [], "epochClosed": false });
        assert_eq!(
            synced,
            json!({
                "accepted": [], "superseded": [], "rejected": [], "published": [commit],
                "refused": [], "complete": true, "gaps": nothing, "wrongSnapshots": [],
            })
        );
        let answer = ask(&admin, "SELECT ?c ?none { ?a ?b ?c }");
        let value = &answer["results"]["results"]["bindings"][0]["c"]["value"];
        assert_eq!(value, "\"c\"\n");
        assert_eq!(answer["epoch"], 0);
        assert_eq!(answer["frontier"].as_array().unwrap().len(), 1);
        assert_eq!(answer["gaps"], nothing);
        let answer = ask(&admin, "ASK { <urn:x> ?b ?c }");
        assert_eq!(answer["results"], json!({ "head": {}, "boolean": false }));

        let late: Value = serde_json::from_str(&report(&sync(&mut bob, &broker, 101))).unwrap();
        let refused = json!([{ "epoch": 0, "reason": "not-admitted" }]);
        assert_eq!(late["refused"], refused);
        assert_eq!(late["complete"], false);
        let gained: Value = serde_json::from_str(&report(&sync(&mut bob, &broker, 1))).unwrap();
        assert_eq!(gained["accepted"], json!([commit]));

        // Bob's edit is lost in the next epoch, which does not remove him.
        let edit = "DELETE { ?a ?b ?c } INSERT { ?a ?b <urn:d> } WHERE { ?a ?b ?c }";
        let lost = update(&mut bob, edit);
        let next = keys.next_epoch(["bob"], VALIDITY).unwrap();
        let begun = next.begin(&mut admin, HistoryPolicy::HistoryRekeyed);
        let begun = hex(&begun.unwrap().0);
        sync(&mut admin, &broker, 1);
        for access in &next.writer("bob").unwrap().access {
            bob.import(access).unwrap();
        }
        let after: Value = serde_json::from_str(&report(&sync(&mut bob, &broker, 1))).unwrap();
        assert_eq!(after["superseded"], json!([lost]));
        assert_eq!(ask(&bob, "ASK {}")["epoch"], 1);
        let known = |client: &Client<MemoryStore>| -> Value {
            serde_json::from_str(&snapshots(client)).unwrap()
        };
        let mut reader = open(next.reader(next.epoch()).unwrap());
        let nothing = json!({ "startedFrom": null, "prunedTo": null, "compared": [] });
        assert_eq!(known(&reader), nothing);
        sync(&mut reader, &broker, 1);
        let start = json!({ "startedFrom": begun, "prunedTo": null, "compared": [] });
        assert_eq!(known(&reader), start);
        let compared = json!([{ "commit": begun, "result": "same" }]);
        let checked = json!({ "startedFrom": null, "prunedTo": begun, "compared": compared });
        assert_eq!(known(&bob), checked);
        let writes = lost_writes(&bob.lost_writes().unwrap());
        assert_eq!(
            serde_json::from_str::<Value>(&writes).unwrap(),
            json!([{
                "commit": lost, "epoch": 0,
                "inserted": ["<urn:a> <urn:b> <urn:d> ."],
                "removed": [r#"<urn:a> <urn:b> "\"c\"\n" ."#],
            }])
        );
    }

    #[test]
    fn a_member_that_cannot_start_gets_no_answer() {
        let keys = BranchKeys::generate(["bob"], VALIDITY).unwrap();
        let next = keys.next_epoch(["carol"], VALIDITY).unwrap();
        let carol = open(next.writer("carol").unwrap());
        let refused = answer(&carol, "ASK {}", &QueryBudget::unlimited());
        assert_eq!(code(&refused.unwrap_err()), "not-ready");
    }

    #[test]
    fn what_is_missing_or_invalid_is_listed() {
        let [a, b] = [1, 2].map(|n| CommitId([n; 32]));
        let gaps = Gaps {
            missing: BTreeSet::from([a]),
            skipped: BTreeSet::from([b]),
            epoch_closed: true,
        };
        let one = SyncReport {
            accepted: BTreeSet::new(),
            superseded: BTreeSet::new(),
            rejected: vec![(b, Rejection::BadSignature)],
            published: BTreeSet::new(),
            refused: Default::default(),
            complete: false,
            gaps,
            wrong_snapshots: BTreeMap::from([
                (
                    a,
                    SnapshotCheck::Different {
                        missing: 3,
                        added: 4,
                    },
                ),
                (b, SnapshotCheck::Unusable),
            ]),
        };
        let value: Value = serde_json::from_str(&report(&one)).unwrap();
        let [a, b] = ["01", "02"].map(|n| n.repeat(32));
        let expected = json!({ "missing": [a], "skipped": [b], "epochClosed": true });
        assert_eq!(value["gaps"], expected);
        assert_eq!(
            value["wrongSnapshots"],
            json!([
                { "commit": a, "result": "different", "missing": 3, "added": 4 },
                { "commit": b, "result": "unusable" },
            ])
        );
        let why = Rejection::BadSignature.to_string();
        assert_eq!(value["rejected"], json!([{ "commit": b, "reason": why }]));
    }

    #[test]
    fn errors_have_codes() {
        let io = || std::io::Error::other("x");
        for (error, expected) in [
            (Error::ReadOnly, "read-only"),
            (Error::EpochClosed, "epoch-closed"),
            (Error::Unpublished, "unpublished"),
            (Error::Store("x"), "store"),
            (Error::StoreIo(io()), "store"),
            (Error::Transport(io()), "transport"),
            (Error::Refused(ErrorCode::RateLimited), "refused"),
            (Error::Query("x".into()), "query"),
            (Error::Paused, "invalid"),
        ] {
            assert_eq!(code(&error), expected, "{error}");
        }
        assert_eq!(reason(ErrorCode::RateLimited), "rate-limited");
    }
}
