#![recursion_limit = "512"]
//! Antelope Manager Server — a Linux replacement.
//!
//! The running server is [`backend`] (the device: `/dev/galaxyN` or a
//! simulated Galaxy 32) -> [`engine`] (reports, one request in flight,
//! cyclic merge, handshake; built on [`codec`]) -> [`server`] (admin and
//! control TCP services, multicast beacon). The modules below describe the
//! older typed views that predate the generic, schema-driven engine.
//!
//! This crate is structured around three layers, intentionally kept
//! independent so each can evolve as the protocol RE work progresses:
//!
//! * [`protocol`] — pure wire types: discovery announces, length-prefixed
//!   framing, server frame envelopes (`cyclic`/`single`/`notification`),
//!   and the positional `[method, args, kwargs]` client RPC envelope.
//!   No I/O.
//!
//! * [`model`] — the device's *domain* model: routing graph, modelled
//!   mixers, monitor/headphones, surround/bass-management, AFX racks,
//!   preamp, sample-rate, etc. Mirrors the components found in
//!   Antelope's session-save JSON so that our state files can
//!   round-trip with the official Launcher.
//!
//! * [`device`] — per-device-model constants: the signal-flow graph,
//!   routing-page count, mixer count, AFX count, etc. Distinct from
//!   `model` because it encodes "what *is* a Galaxy 32" vs. "what *is*
//!   any modelled mixer."
//!
//! Findings sourced from captures #1–#7 and the saved session file
//! (see `notes/` and `docs/PROTOCOL.md`). Anything not yet observed is
//! either omitted or marked `TBD`.

pub mod backend;
pub mod codec;
pub mod device;
pub mod engine;
pub mod guard;
pub mod model;
pub mod protocol;
pub mod samples;
pub mod server;

pub use protocol::{
    discovery::{Announce, AdminProperties, ControlProperties},
    envelope::{ClientCall, Header, RpcCall, ServerFrame},
    framing::{decode_frame, encode_frame, FrameError},
};
