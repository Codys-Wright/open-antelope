//! `set_mute` — master/monitor mute toggle (distinct from
//! `set_mixer.kwargs.mute` per-strip).
//!
//! Observed: `[output_id, 0|1]`, no kwargs.

use serde::{Deserialize, Serialize};

use super::{EmptyKwargs, RpcMethod};

#[derive(Debug, Clone, Copy)]
pub struct SetMute;

impl RpcMethod for SetMute {
    const NAME: &'static str = "set_mute";
    const PAYLOAD_ID: Option<u8> = Some(8);
    type Args = Args;
    type Kwargs = EmptyKwargs;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Args(pub u8, pub u8);

impl Args {
    pub fn new(output_id: u8, on: bool) -> Self {
        Self(output_id, if on { 1 } else { 0 })
    }
    pub fn output_id(&self) -> u8 {
        self.0
    }
    pub fn on(&self) -> bool {
        self.1 != 0
    }
}
