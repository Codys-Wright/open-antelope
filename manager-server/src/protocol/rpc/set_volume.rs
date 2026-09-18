//! `set_volume` — write the master/monitor volume for one output.
//!
//! Observed (capture #6): `["set_volume", [0, 34], {}]` — output id 0,
//! value 34. Five calls during a master-fader drag (34→35→34→30→31).

use serde::{Deserialize, Serialize};

use super::{EmptyKwargs, RpcMethod};

#[derive(Debug, Clone, Copy)]
pub struct SetVolume;

impl RpcMethod for SetVolume {
    const NAME: &'static str = "set_volume";
    const PAYLOAD_ID: Option<u8> = Some(7);
    type Args = Args;
    type Kwargs = EmptyKwargs;
}

/// `[output_id, volume]`. `output_id` indexes into
/// `com.antelope.app.monitor_headphones.volumes` (or the line-out
/// equivalent). Observed value range: 30..35 (small). Schema declares
/// `volume` as `uint16`, so the value space is 0..65535 — we just
/// store the raw u16.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Args(pub u8, pub u16);

impl Args {
    pub fn new(output_id: u8, volume: u16) -> Self {
        Self(output_id, volume)
    }
    pub fn output_id(&self) -> u8 {
        self.0
    }
    pub fn volume(&self) -> u16 {
        self.1
    }
}
