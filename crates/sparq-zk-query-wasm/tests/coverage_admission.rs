#![deny(clippy::undocumented_unsafe_blocks)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{json, Value};
use sparq_zk_query_wasm::host_call;

const DOCUMENT_BYTES: usize = 64 * 1024 + 1;
static DOCUMENT_ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

struct Counting;

// SAFETY: All arguments pass through unchanged to System. The counter
// reads only the requested size and never accesses allocation pointers.
unsafe impl GlobalAlloc for Counting {
    // SAFETY: The caller supplies a valid layout for System.
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.size() >= DOCUMENT_BYTES {
            DOCUMENT_ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: The caller's layout is passed through unchanged.
        unsafe { System.alloc(layout) }
    }

    // SAFETY: All pointers from this allocator originate from System.
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: The pointer and layout come from this System-backed allocator.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn stored_request_operations_refuse_oversized_coverage_without_a_second_buffer() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../js/zk-query/test/fixtures/authenticated.json"
    ))
    .unwrap();
    let mut request = fixture["request"].clone();
    request["policy"]["coverage"] = json!({
        "authority": {"issuer": "urn:authority", "verificationMethod": "urn:key", "publicKey": "invalid"},
        "scope": {"registry": "urn:registry", "subject": "urn:subject", "claimTypes": ["urn:claim"],
                  "periodStart": 0, "periodEnd": 1, "method": "urn:method", "profile": "urn:profile"},
        "credential": {"graphNQuads": "", "proofConfigNQuads": "", "saltHex": "invalid",
                       "rootHex": "", "count": 0, "issuer": "invalid", "signatureHex": ""}
    });
    for field in ["graphNQuads", "proofConfigNQuads"] {
        let mut request = request.clone();
        // Use an unescaped JSON string so the parser can read it without escape scratch space.
        request["policy"]["coverage"]["credential"][field] = json!("a".repeat(DOCUMENT_BYTES));
        let input = json!({"request": request, "credentials": false, "clock": 1}).to_string();
        for operation in ["holder", "auditArtifact", "prepareProof"] {
            DOCUMENT_ALLOCATIONS.store(0, Ordering::Relaxed);
            let refusal = host_call(operation, &input).unwrap_err();
            let allocations = DOCUMENT_ALLOCATIONS.load(Ordering::Relaxed);
            assert_eq!(
                refusal,
                "invalid query-method input: coverage document size"
            );
            assert!(
                allocations <= 1,
                "{operation} for {field} allocated {allocations} document-sized buffers"
            );
        }
    }
}
