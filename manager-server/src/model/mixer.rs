//! `com.antelope.components.modelled_mixer#$#0..3`.
//!
//! Each modelled mixer is a 32-channel × 2-output strip. State on disk
//! is wrapped as `{"memento_ver": <int>, "data": <Value>}` — Antelope
//! versions the per-mixer payload independently of the outer
//! component envelope. We keep the inner `data` as opaque `Value` for
//! now since we haven't seen a saved session with non-defaults to
//! decode.
//!
//! The on-wire representation is the per-strip-sender `set_mixer`
//! call (see [`crate::protocol::rpc::set_mixer`]), which writes one
//! `MixerStripSender` slot at a time.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// On-disk component memento for one of the four modelled mixers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelledMixer {
    pub memento_ver: u32,
    /// Free-form mixer state. Will be replaced with a typed view once
    /// we have a non-default saved session to template against.
    pub data: Value,
}

/// In-memory representation of one strip-sender slot — what
/// `set_mixer` writes per call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MixerStripSender {
    pub sender: u8,
    pub level: u8,
    /// 6-bit field on the wire; we keep a u8 here.
    pub pan: u8,
    pub mute: bool,
    pub solo: bool,
    pub send: u8,
}

/// One mixer strip = one or more sender slots (stereo strips have 2).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MixerStrip {
    /// Sender slots, indexed by `sender` field.
    pub senders: Vec<MixerStripSender>,
}
