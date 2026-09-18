//! `set_dim` — toggle the dim attenuation on a monitor output.
//!
//! Observed: `[output_id, 0|1]`, no kwargs.

use serde::{Deserialize, Serialize};

use super::{EmptyKwargs, RpcMethod};

#[derive(Debug, Clone, Copy)]
pub struct SetDim;

impl RpcMethod for SetDim {
    const NAME: &'static str = "set_dim";
    /// Not yet observed in the schema dump; left as `None` until we
    /// can confirm the binary payload_id.
    const PAYLOAD_ID: Option<u8> = None;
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
