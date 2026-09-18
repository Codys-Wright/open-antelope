//! `set_mixer` — write one strip-sender slot of a modelled mixer.
//!
//! Wire form (capture #4, capture #5):
//!
//! ```json
//! ["set_mixer", [<mixer_id>, <channel>], {
//!   "sender": <u8>, "level": <u8>, "pan": <u8>,
//!   "mute": <0|1>, "solo": <0|1>, "send": <u8>
//! }]
//! ```
//!
//! ## Semantics
//!
//! * `args[0]` (`mixer_id`) selects which of the four modelled mixers.
//! * `args[1]` (`channel`) selects the input channel slot of that mixer.
//! * `kwargs` carries the **full state of that slot** — even if only
//!   one knob changed, every other field is echoed. Implementations
//!   must replace the slot atomically on receipt.
//! * Stereo-linked strips emit one call per sender (sender 1 and 2);
//!   the link itself lives in [`super::set_stereo_link`].
//! * Drags emit one call per visible UI tick (~30 Hz, no batching).
//! * The server does not reply on the writer's connection, but with
//!   `auto_send_notification: true` it fans the write out to other
//!   subscribers as a `single` (cmd 117) frame.
//!
//! ## Bit-packed binary mirror
//!
//! The schema's `params.fields` list packs to **5 bytes** total when
//! sent on the binary cmd-0x70 path:
//!
//! ```text
//! [mixer_id u8][channel u8][level u8]
//! [ pan_6 | mute_1 | solo_1 ]   <- single byte, bit-packed
//! [send u8]
//! ```
//!
//! We don't speak the binary path yet, but the JSON form is decoded /
//! encoded losslessly here.

use serde::{Deserialize, Serialize};

use super::{EmptyKwargs as _Unused, RpcMethod};

/// Phantom type for the `set_mixer` method.
#[derive(Debug, Clone, Copy)]
pub struct SetMixer;

impl RpcMethod for SetMixer {
    const NAME: &'static str = "set_mixer";
    const PAYLOAD_ID: Option<u8> = Some(20);
    const AUTO_SEND_NOTIFICATION: bool = true;

    type Args = Args;
    type Kwargs = Kwargs;
}

/// Positional args: `[mixer_id, channel]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Args(pub u8, pub u8);

impl Args {
    pub fn new(mixer_id: u8, channel: u8) -> Self {
        Self(mixer_id, channel)
    }
    pub fn mixer_id(&self) -> u8 {
        self.0
    }
    pub fn channel(&self) -> u8 {
        self.1
    }
}

/// Full strip-sender state. All fields are required on every write —
/// the server does not merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kwargs {
    /// Which sender slot of this strip. Observed values: 1, 2.
    /// Stereo-linked strips send two writes, one per sender.
    pub sender: u8,

    /// Fader level. ubyte (0..255). Resting/default is small (~6 in
    /// observed captures); range and units (linear vs. dB index) are
    /// not yet pinned down.
    pub level: u8,

    /// Pan. **6-bit field** in the binary mirror (0..63). Center is
    /// presumably 32. Observed JSON values: 2..62.
    pub pan: u8,

    /// Mute boolean. Wire JSON uses 0/1 ints rather than `true`/`false`.
    #[serde(deserialize_with = "u8_as_bool", serialize_with = "bool_as_u8")]
    pub mute: bool,

    /// Solo boolean (0/1).
    #[serde(deserialize_with = "u8_as_bool", serialize_with = "bool_as_u8")]
    pub solo: bool,

    /// FX-bus send level/index. ubyte; observed values vary
    /// per-session (96 in capture #4, 95 in capture #5).
    pub send: u8,
}

fn u8_as_bool<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    let v = u8::deserialize(d)?;
    Ok(v != 0)
}

fn bool_as_u8<S: serde::Serializer>(b: &bool, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_u8(if *b { 1 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::envelope::{ClientCall, RpcCall};

    /// Verbatim from capture #4 (sender 2, level 6, full kwargs).
    const SAMPLE: &str = r#"["set_mixer", [0, 2], {"sender": 2, "level": 6, "pan": 62, "mute": 1, "solo": 0, "send": 96}]"#;

    #[test]
    fn typed_round_trip() {
        // Decode untyped first to confirm shape.
        let untyped: RpcCall = serde_json::from_str(SAMPLE).unwrap();
        assert_eq!(untyped.method, "set_mixer");

        // Re-encode via the typed wrapper.
        let typed = ClientCall::<SetMixer>::new(
            Args(0, 2),
            Kwargs {
                sender: 2,
                level: 6,
                pan: 62,
                mute: true,
                solo: false,
                send: 96,
            },
        );
        let s = serde_json::to_string(&typed).unwrap();
        // Round-trip through the untyped form.
        let untyped2: RpcCall = serde_json::from_str(&s).unwrap();
        assert_eq!(untyped2.method, "set_mixer");
        assert_eq!(untyped2.args, untyped.args);
        assert_eq!(untyped2.kwargs.get("sender").unwrap(), &serde_json::json!(2));
        assert_eq!(untyped2.kwargs.get("mute").unwrap(), &serde_json::json!(1));
    }
}

// Suppress the unused import warning for re-export crowding.
#[allow(dead_code)]
type Unused = _Unused;
