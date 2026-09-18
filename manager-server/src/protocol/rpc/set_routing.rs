//! `set_routing` — write one full page of the routing matrix.
//!
//! Wire form (capture #7):
//!
//! ```json
//! ["set_routing", [<page_index>, [[src_type, src_idx]; 32]], {}]
//! ```
//!
//! Each call ships the entire 32-pair page; visibility-off is encoded
//! by replacing the unique source pair with a default sentinel
//! (typically `[0, X]` repeats).
//!
//! Source-type integers are not yet cross-walked to the named groups
//! in `notes/samples/session_save_galaxy32.json`. See task #19.

use serde::{Deserialize, Serialize};

use super::{EmptyKwargs, RpcMethod};

#[derive(Debug, Clone, Copy)]
pub struct SetRouting;

impl RpcMethod for SetRouting {
    const NAME: &'static str = "set_routing";
    const PAYLOAD_ID: Option<u8> = Some(19);
    const AUTO_SEND_NOTIFICATION: bool = true;
    type Args = Args;
    type Kwargs = EmptyKwargs;
}

/// `(page_index, sources)` where `sources` is exactly 32 entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Args(pub u8, pub Vec<SourcePair>);

impl Args {
    pub fn new(page_index: u8, sources: Vec<SourcePair>) -> Self {
        Self(page_index, sources)
    }
    pub fn page_index(&self) -> u8 {
        self.0
    }
    pub fn sources(&self) -> &[SourcePair] {
        &self.1
    }
}

/// `[src_type, src_idx]` — a 2-tuple identifying the source feeding one
/// destination slot. Both fields are u8 in observed traffic.
///
/// # Wire-shape asymmetry
///
/// The matching `get_routing` reply uses the *named-object* form
/// `{"in_periph_id": u8, "in_chann": u8}` instead of this positional
/// pair. The two are equivalent: `src_type == in_periph_id`,
/// `src_idx == in_chann`. See [`GetRoutingBankConfig`] for the read
/// side.
///
/// # `src_type == 0` is the unrouted sentinel
///
/// `periph_id 0` consistently appears as the default fill in unused
/// destination slots. The session file's
/// `connected_to: "MUTE0CH1"` corresponds to writing
/// `(src_type=0, src_idx=0)` here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcePair(pub u8, pub u8);

impl SourcePair {
    pub fn new(src_type: u8, src_idx: u8) -> Self {
        Self(src_type, src_idx)
    }
    pub fn src_type(&self) -> u8 {
        self.0
    }
    pub fn src_idx(&self) -> u8 {
        self.1
    }

    /// Sentinel encoding "no source" — the wire equivalent of the
    /// session file's `connected_to: "MUTE0CH1"`.
    pub const UNROUTED: SourcePair = SourcePair(0, 0);

    pub fn is_unrouted(&self) -> bool {
        self.0 == 0
    }
}

/// One row of the `bank_configs` array in a `get_routing` reply.
///
/// Decoded from cmd-117 single frames in capture #3 (Launcher
/// cold-start walked `ext3=0..18`, receiving 19 of these banks back).
/// Each bank is a fixed 64-row array — destinations padded with
/// `(in_periph_id=0, in_chann=0)` when the destination has fewer
/// channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetRoutingBankConfig {
    pub in_periph_id: u8,
    pub in_chann: u8,
}

/// `get_routing` reply payload (the `contents` of cmd-117 single
/// frames carrying routing data).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetRoutingReply {
    pub bank_idx: u8,
    pub bank_configs: Vec<GetRoutingBankConfig>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real bank-0 reply slice from capture #3 (truncated to 4 entries
    /// for test brevity).
    const SAMPLE: &str = r#"{
        "bank_idx": 0,
        "bank_configs": [
            {"in_periph_id": 15, "in_chann": 0},
            {"in_periph_id": 15, "in_chann": 1},
            {"in_periph_id": 14, "in_chann": 0},
            {"in_periph_id": 0,  "in_chann": 0}
        ]
    }"#;

    #[test]
    fn get_routing_reply_roundtrip() {
        let r: GetRoutingReply = serde_json::from_str(SAMPLE).unwrap();
        assert_eq!(r.bank_idx, 0);
        assert_eq!(r.bank_configs.len(), 4);
        assert_eq!(r.bank_configs[3].in_periph_id, 0);
        let s = serde_json::to_string(&r).unwrap();
        let r2: GetRoutingReply = serde_json::from_str(&s).unwrap();
        assert_eq!(r, r2);
    }
}
