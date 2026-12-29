//! The per-query half of the access audit ([`AppState::with_graph_read_audit`](crate::AppState),
//! `--access-audit-graphs`): which graphs the engine read to answer a query on `/sparql`.
//!
//! The access record names what a request addressed, and is written with the response head. What a
//! query reads is known only once it has been evaluated, which for a streamed answer is later and
//! on another thread. So it is a record of its own, written when the evaluation ends.
//!
//! Without the `access-audit` feature the same names exist, but no audit can be created.

#[cfg(feature = "access-audit")]
mod imp {
    use std::sync::Arc;

    use sparq_engine::{with_read_trace, ReadTrace};

    use crate::access_audit::{Actor, AuditSink, GraphReadEvent};

    /// Most graph names in one record.
    const MAX_GRAPHS: usize = 1024;

    /// The audit of one query.
    pub(crate) struct ReadAudit {
        pub(crate) sink: Arc<dyn AuditSink>,
        pub(crate) actor: Actor,
        pub(crate) fingerprint: String,
    }

    impl ReadAudit {
        fn run<T>(self, evaluate: impl FnOnce() -> T) -> T {
            // Records on drop, so that a query which fails or panics is recorded as well.
            let audit = Pending {
                trace: ReadTrace::new(MAX_GRAPHS),
                audit: Some(self),
            };
            with_read_trace(&audit.trace, evaluate)
        }
    }

    struct Pending {
        trace: Arc<ReadTrace>,
        audit: Option<ReadAudit>,
    }

    impl Drop for Pending {
        fn drop(&mut self) {
            if let Some(ReadAudit {
                sink,
                actor,
                fingerprint,
            }) = self.audit.take()
            {
                let event = GraphReadEvent::new(actor, fingerprint, self.trace.reads());
                sink.record_graph_reads(&event);
            }
        }
    }

    pub(crate) fn audited<T>(audit: Option<ReadAudit>, evaluate: impl FnOnce() -> T) -> T {
        match audit {
            Some(audit) => audit.run(evaluate),
            None => evaluate(),
        }
    }
}

#[cfg(not(feature = "access-audit"))]
mod imp {
    pub(crate) type ReadAudit = std::convert::Infallible;

    #[inline(always)]
    pub(crate) fn audited<T>(_: Option<ReadAudit>, evaluate: impl FnOnce() -> T) -> T {
        evaluate()
    }
}

/// Evaluates a query and records the graphs that it reads, if it is audited.
pub(crate) use imp::audited;
pub(crate) use imp::ReadAudit;
