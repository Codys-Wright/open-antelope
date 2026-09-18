//! `set_stereo_link` — link/unlink a stereo strip pair.
//!
//! Observed (capture #5): two calls during a single toggle pair,
//! `[3, 0, 0]` then `[3, 0, 1]` — i.e. unlink, then re-link, on
//! pair index 3.

use serde::{Deserialize, Serialize};

use super::{EmptyKwargs, RpcMethod};

/// Phantom type for the `set_stereo_link` method.
#[derive(Debug, Clone, Copy)]
pub struct SetStereoLink;

impl RpcMethod for SetStereoLink {
    const NAME: &'static str = "set_stereo_link";
    const PAYLOAD_ID: Option<u8> = Some(34);
    const AUTO_SEND_NOTIFICATION: bool = true;

    type Args = Args;
    type Kwargs = EmptyKwargs;
}

/// `[pair_index, mode, link_state]`.
///
/// * `pair_index` — which stereo pair on the device.
/// * `mode` — meaning unconfirmed; observed always 0.
/// * `link_state` — 0 = unlinked, 1 = linked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Args(pub u8, pub u8, pub u8);

impl Args {
    pub fn new(pair_index: u8, link_state: bool) -> Self {
        Self(pair_index, 0, if link_state { 1 } else { 0 })
    }
    pub fn pair_index(&self) -> u8 {
        self.0
    }
    pub fn link_state(&self) -> bool {
        self.2 != 0
    }
}
