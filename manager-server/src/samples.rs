//! Captured Galaxy 32 samples from `notes/samples/`, compiled in for the
//! fake device and the tests.

use serde_json::Value;

use crate::codec::Factory;

/// The `initialize_format` frame body Antelope's Launcher sends (format v24).
pub const CLIENT_INITIALIZE_FORMAT: &str =
    include_str!("../../notes/samples/client_initialize_format.json");
/// One idle cyclic envelope from the real server.
pub const CYCLIC_STATE_IDLE: &str =
    include_str!("../../notes/samples/cyclic_state_galaxy32_idle.json");
/// The 19 routing pages and the AFX instance catalog of the real unit.
pub const GET_ROUTING_REPLIES: &str =
    include_str!("../../notes/samples/get_routing_replies_galaxy32.json");

/// The `[fmt]` argument of [`CLIENT_INITIALIZE_FORMAT`].
pub fn galaxy32_format() -> Value {
    let v: Value = serde_json::from_str(CLIENT_INITIALIZE_FORMAT).expect("sample is JSON");
    v[1][0].clone()
}

/// A factory initialised with the Galaxy 32 v24 format.
pub fn galaxy32_factory() -> Factory {
    let mut f = Factory::new();
    f.initialize_format(&galaxy32_format())
        .expect("sample format lays out");
    f
}
