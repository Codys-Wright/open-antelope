//! Wire-format types for the Antelope Manager Server protocol.
//!
//! Three sub-layers, all serde-driven:
//!
//! * [`discovery`] — UDP multicast announce JSON envelope sent to
//!   `239.192.5.8:5008` ~2 Hz per service per interface.
//! * [`framing`]   — TCP control framing: `[u32 BE length, INCLUSIVE][JSON body]`.
//! * [`envelope`]  — The two JSON envelope shapes: server-side
//!   `{type, header, contents}` object and client-side `[method, args, kwargs]`
//!   array.
//! * [`rpc`]       — Strongly-typed wrappers for every RPC method we've
//!   observed live, plus a [`rpc::RpcMethod`] trait so unobserved
//!   methods can be added without touching the core types.

pub mod discovery;
pub mod envelope;
pub mod framing;
pub mod registry;
pub mod rpc;
