//! Public fixture descriptors shared by the native runner and the JS host.
use serde_json::Value;
use sparq_zk_query::{
    capacity::{Bounds, OpeningProfile},
    codegen::{generate_operator_fixture, generate_suite_fixture, Package},
    lower::lower,
    plan::{GenerationMode, Plan},
    Error,
};

fn invalid() -> Error {
    Error::Invalid("corpus fixture descriptor".into())
}

pub(crate) const B: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 16,
    rows_per_table: 4,
};

pub(crate) fn bounds(fixture: &Value) -> Result<Bounds, Error> {
    if let Some(rows) = fixture.get("rows") {
        return Ok(Bounds {
            rows_per_table: rows
                .as_u64()
                .ok_or_else(invalid)?
                .try_into()
                .map_err(|_| invalid())?,
            quads_per_credential: fixture
                .get("quads")
                .map_or(Ok(4), |n| n.as_u64().ok_or_else(invalid))?
                .try_into()
                .map_err(|_| invalid())?,
            ..B
        });
    }
    if fixture["id"]
        .as_str()
        .ok_or_else(invalid)?
        .starts_with("expr-")
    {
        Ok(Bounds {
            quads_per_credential: 4,
            rows_per_table: match fixture.get("rows_per_table") {
                Some(rows) => {
                    u32::try_from(rows.as_u64().ok_or_else(invalid)?).map_err(|_| invalid())?
                }
                None => B.rows_per_table,
            },
            ..B
        })
    } else if fixture["id"] == "reject-construct" {
        Ok(Bounds {
            rows_per_table: 16,
            ..B
        })
    } else {
        Ok(B)
    }
}

// A signed case must exercise the same credential openings and value reads in
// execution, the host oracle and both compilers. Select the ABI from the case.
pub(crate) fn corpus_plan(
    fixture: &Value,
) -> Result<(Plan, GenerationMode), sparq_zk_query::Error> {
    let plan = lower(
        fixture["query"].as_str().ok_or_else(invalid)?,
        bounds(fixture)?,
    )?;
    let profile = match fixture.get("signed_profile") {
        None => return Ok((plan, GenerationMode::Operator)),
        Some(value) => match value.as_str().ok_or_else(invalid)? {
            "solid" => OpeningProfile::Solid,
            "long-objects" => OpeningProfile::LongObjects,
            "wide" => OpeningProfile::Wide,
            _ => return Err(invalid()),
        },
    };
    Ok((plan.with_opening_profile(profile), GenerationMode::Suite))
}

pub(crate) fn package(plan: &Plan, mode: GenerationMode) -> Result<Package, Error> {
    let package = match mode {
        GenerationMode::Suite => generate_suite_fixture(plan),
        GenerationMode::Operator => generate_operator_fixture(plan),
        GenerationMode::CanonicalEnvelope => return Err(invalid()),
    }?;
    if package.name != format!("query_{}", plan_hash(plan, mode)) {
        return Err(Error::Invalid("fixture plan and program identity".into()));
    }
    Ok(package)
}

pub(crate) fn plan_hash(plan: &Plan, mode: GenerationMode) -> String {
    sparq_zk_query::statement::hex(plan.hash_for(mode))[2..].to_owned()
}
