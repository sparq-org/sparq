//! `stop_when` ends each kind of work soon after it is asked to.

use sparq_jsonld::compact::compact_expanded;
use sparq_jsonld::frame::{frame_match_from_rdf, FrameOptions};
use sparq_jsonld::from_rdf::{from_rdf, FromRdfOptions, RdfQuad, RdfTerm};
use sparq_jsonld::{stop_when, Json, JsonLdErrorCode, JsonLdOptions, NoopLoader};
use std::cell::Cell;
use std::rc::Rc;

const VALUES: usize = 1_000;

#[test]
fn each_kind_of_work_asks_for_every_value() {
    let quad = |i: usize| RdfQuad {
        subject: RdfTerm::Iri("http://ex/s".to_owned()),
        predicate: RdfTerm::Iri(format!("http://ex/p{i}")),
        object: RdfTerm::Iri(format!("http://ex/o{i}")),
        graph: None,
    };
    let quads: Vec<_> = (0..VALUES).map(quad).collect();
    let options = JsonLdOptions::default();
    let convert = || from_rdf(&quads, &FromRdfOptions::default());
    let document = convert().unwrap();
    let compact = || compact_expanded(&document, &Json::obj(), &options, &NoopLoader);
    let frame = || {
        frame_match_from_rdf(document.clone(), &Json::obj(), &options, &FrameOptions::default(), &NoopLoader)
            .map(|_| Json::obj())
    };
    type Work<'a> = &'a dyn Fn() -> Result<Json, sparq_jsonld::JsonLdError>;
    let kinds: [(&str, Work<'_>); 3] = [("convert", &convert), ("compact", &compact), ("frame", &frame)];
    for (kind, work) in kinds {
        let asked = Rc::new(Cell::new(0));
        // Stops at the given question, and returns how many were asked.
        let run = |stop_at: usize| {
            asked.set(0);
            let count = asked.clone();
            let stopped = move || {
                count.set(count.get() + 1);
                count.get() >= stop_at
            };
            (stop_when(stopped, work), asked.get())
        };
        let (result, all) = run(usize::MAX);
        assert!(result.is_ok() && all >= VALUES, "{kind}: {all}");
        let (result, asked) = run(VALUES / 2);
        assert_eq!((result.unwrap_err().code(), asked), (JsonLdErrorCode::ContextOverflow, VALUES / 2), "{kind}");
        // It does not outlive the call.
        assert!(work().is_ok(), "{kind}");
    }
}
