//! Framing shared by the two routing examples.
use super::RESULT_MARKER;

pub(super) fn emit(row: &serde_json::Value) {
    // Cargo tracks option_env! as a build input. Keep direct invocations
    // of the same executable compatible with the public result format.
    if let (Some(id), Some(_)) = (
        option_env!("SPARQ_ROUTING_BUILD_ID"),
        std::env::var_os("SPARQ_ROUTING_FRAMED"),
    ) {
        println!("{RESULT_MARKER}{id} {row}");
    } else {
        println!("{RESULT_MARKER}{row}");
    }
}
