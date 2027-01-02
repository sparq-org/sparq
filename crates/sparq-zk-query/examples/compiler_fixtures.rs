//! The Node compiler-agreement gate uses the same fixture merge as coverage.rs.
#[path = "../tests/support/coverage_manifest.rs"]
mod inventory;

fn main() {
    println!(
        "{}",
        serde_json::to_string(&inventory::compiler_cases()).unwrap()
    );
}
