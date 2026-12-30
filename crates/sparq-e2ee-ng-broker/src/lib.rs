//! # sparq-e2ee-ng-broker — the opaque broker of the E2EE-NG profile
//!
//! It stores encrypted blocks by topic and passes announcements on, speaking
//! [`sparq_e2ee_ng::broker_protocol`]. It holds no key and depends on neither the
//! query engine, the store nor the CRDT; `tests/boundary.rs` checks the resolved
//! dependency graph.
//!
//! * [`Broker`] — the state machine, without IO or clock;
//! * [`MemoryTransport`] — a client connection to a [`Broker`] in the same
//!   process, for testing a sync client;
//! * [`Server`] — the TCP listener that the `sparq-e2ee-ng-brokerd` binary runs.
//!   With the feature `websocket` it can also serve browsers.
//!
//! ## Limits of trust
//!
//! Research-grade and externally unaudited (`sq-qhy4`). A broker observes topics,
//! connections, sizes and timing, and can tell by the admin key which topics
//! belong to one repository; it can withhold, repeat or reorder. Clients check everything they receive. The server has no
//! TLS and does not authenticate readers: knowing a topic id is enough to fetch
//! its ciphertext. Run it behind a proxy that provides TLS.
//!
//! ## Example
//!
//! ```
//! use std::sync::{Arc, Mutex};
//! use sparq_e2ee_ng::broker_protocol::{AdmissionGrant, BrokerClient, BrokerTransport, Incoming, Response};
//! use sparq_e2ee_ng::capability::Validity;
//! use sparq_e2ee_ng::ids::{Epoch, TopicId};
//! use sparq_e2ee_ng::sign::SecretSigningKey;
//! use sparq_e2ee_ng_broker::{Broker, BrokerConfig, MemoryTransport};
//!
//! let broker = Arc::new(Mutex::new(Broker::new(BrokerConfig::default())?));
//! let mut link = MemoryTransport::connect(broker, || 1_000)?;
//! let mut client = BrokerClient::new(8 << 20);
//!
//! let (_, frame) = client.hello();
//! link.send(&frame)?;
//! client.receive(&link.recv()?.expect("an answer"))?;
//!
//! // The admin admits a publisher to a topic; the publisher opens it.
//! let (admin, publisher) = (SecretSigningKey::generate(), SecretSigningKey::generate());
//! let validity = Validity { not_before: 0, not_after: 2_000 };
//! let grant = AdmissionGrant::sign(
//!     &admin, TopicId::random(), Epoch(0), Some(&publisher.public()), validity,
//! )?;
//! let (id, frame) = client.open_with_grant(grant, &publisher)?;
//! link.send(&frame)?;
//! let answer = client.receive(&link.recv()?.expect("an answer"))?;
//! assert_eq!(answer, Incoming::Reply { request_id: id, response: Response::Ok });
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

mod broker;
mod journal;
mod log;
mod memory;
mod server;
mod state;
#[cfg(feature = "websocket")]
mod websocket;

pub use broker::{Broker, BrokerConfig, ConnectionId, GcReport, Turn};
pub use log::LogRecord;
pub use memory::MemoryTransport;
pub use server::{Server, ServerConfig};
