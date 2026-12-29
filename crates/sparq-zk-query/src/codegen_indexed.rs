//! Indexed suite wiring. All position, interval and authentication checks
//! live in the indexed gadget module.
use super::*;
use crate::indexed::{depth, Access};

pub(super) fn declare(
    source: &mut String,
    access: &Access,
    c: usize,
    n: u32,
    resource: u32,
    lexical: u32,
) {
    let run = access.run.unwrap();
    writeln!(source, "    header_{c}: core::indexed::Header,").unwrap();
    for scan in &access.scans {
        let i = scan.node;
        let leaf = format!("core::indexed::Leaf<{resource},{lexical},{}>", depth(n));
        writeln!(
            source,
            "    entries_{i}_{c}: [{leaf}; {run}],\n    length_{i}_{c}: u32,"
        )
        .unwrap();
        if !access.presence {
            writeln!(
                source,
                "    start_{i}_{c}: u32,\n    before_{i}_{c}: {leaf},\n    after_{i}_{c}: {leaf},"
            )
            .unwrap();
        }
    }
}

pub(super) fn open(
    source: &mut String,
    plan: &Plan,
    access: &Access,
    term: impl Fn(u32) -> String,
    wiring: &mut Wiring,
) {
    let opening = plan.opening_profile().limits();
    let (resource, lexical) = (opening.resource, opening.object);
    let run = access.run.unwrap();
    let capacities = plan.credential_quad_capacities();
    let total = plan.capacity.credentials * run;
    let headers = array((0..capacities.len()).map(|c| format!("header_{c}")));
    writeln!(
        source,
        "    core::indexed::one_credential_per_issuer({headers}, credential_flags);"
    )
    .unwrap();
    for (c, n) in capacities.iter().enumerate() {
        let revealed = revealed_slot(c);
        let method = opening.method;
        writeln!(source,"    let (message_{c},issuer_{c})=core::indexed::authenticate::<{n},{method}>(header_{c},credential_proof_{c},counts[{c}],credential_quad_bounds[{c}],credential_flags[{c}],signature_mode,{revealed},policy);").unwrap();
    }
    let messages = array((0..capacities.len()).map(|c| format!("message_{c}")));
    let issuers = array((0..capacities.len()).map(|c| format!("issuer_{c}")));
    // A path does not expose the whole unsalted graph. Equal content words
    // require distinct authorized issuers for every occupied pair.
    writeln!(source,"    core::ops_core_statement::check_suite_dataset({messages}, {issuers}, [[0;2];{}], credential_count, presentation_salt, input_commitment);",plan.capacity.credentials).unwrap();
    if access.presence {
        writeln!(source, "    core::indexed::positive(result);").unwrap();
    }
    for scan in &access.scans {
        let i = scan.node;
        let mut data = format!("core::ops_core_suite::empty_dataset::<{total}>()");
        let mut key = 0;
        if !access.presence {
            // Free slots and missing bounds go through the shared wiring, which
            // also imports the helper they name.
            let pattern = array(scan.pattern.iter().map(|p| match p {
                Slot::Variable(_) => wiring.unbound(),
                Slot::Parameter(p) => term(*p),
            }));
            let mut bound = |v: Option<(u32, bool)>| {
                v.map_or_else(|| (wiring.unbound(), false), |(p, inc)| (term(p), inc))
            };
            let (lo, include_lo) = bound(scan.interval.lower);
            let (hi, include_hi) = bound(scan.interval.upper);
            key = u8::from(scan.reads_object_key());
            writeln!(source,"    let query_{i}=core::indexed::Query {{pattern:{pattern},lo:{lo},hi:{hi},include_lo:{include_lo},include_hi:{include_hi}}};").unwrap();
        }
        for (c, n) in capacities.iter().enumerate() {
            let bits = depth(*n);
            let args=format!("{data},entries_{i}_{c},length_{i}_{c},credential_proof_{c}.salt,counts[{c}],header_{c}.pos,{c}");
            data = format!("scan_{i}_{c}");
            if access.presence {
                writeln!(source, "    let {data}=core::indexed::presence({args});").unwrap();
            } else {
                writeln!(source,"    let {data}=core::indexed::range::<{resource},{lexical},{bits},{run},{total},{key}>({args},start_{i}_{c},before_{i}_{c},after_{i}_{c},query_{i});").unwrap();
            }
        }
        writeln!(source, "    let dataset_{i}={data};").unwrap();
    }
}
