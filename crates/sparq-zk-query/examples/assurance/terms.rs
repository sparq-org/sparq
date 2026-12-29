//! Input-term catalogue for decoding the actual public cells in the two experiments.
use oxrdf::Term;
use serde_json::{json, Value};
use sparq_zk_query::{
    credential::SuiteEncoder,
    interp::{Cell, EncodeTerm},
    statement::hex,
    Error,
};

pub(super) fn encode(term: &Term, dict: &mut Value) -> Result<Cell, Error> {
    let mut c = SuiteEncoder.encode(term)?;
    if c.kind == 2 {
        c.scope = 1;
    }
    let id = hex(c.enc);
    let entry = json!({"term":term.to_string(),"kind":c.kind,"dt":hex(c.dt),"lang":hex(c.lang)});
    if !dict[&id].is_null() && dict[&id] != entry {
        return Err(Error::Invalid("encoding collision".into()));
    }
    dict[id] = entry;
    Ok(c)
}
