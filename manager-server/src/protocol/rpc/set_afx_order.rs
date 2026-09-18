//! `set_afx_order` — write the ordered list of effects inserted on a
//! strip's AFX rack.
//!
//! Wire form (capture #8, AFX2DAW session):
//!
//! ```json
//! ["set_afx_order", [<strip>, [{"type": <type_id>, "inst": <int>}, ...]], {}]
//! ```
//!
//! The chain is *cumulative* — adding one effect re-emits the whole
//! list. As with every `set_*` we've decoded, the protocol treats
//! this as a full-state replacement.

use serde::{Deserialize, Serialize};

use super::{EmptyKwargs, RpcMethod};

#[derive(Debug, Clone, Copy)]
pub struct SetAfxOrder;

impl RpcMethod for SetAfxOrder {
    const NAME: &'static str = "set_afx_order";
    /// Not yet pinned in the schema dump's grouping; the registry
    /// row may carry it.
    const PAYLOAD_ID: Option<u8> = None;
    type Args = Args;
    type Kwargs = EmptyKwargs;
}

/// `[strip_index, chain]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Args(pub u8, pub Vec<AfxSlot>);

/// One slot in the insert chain. `type` is the effect type id
/// (matching the leading positional arg of the corresponding
/// `set_<effect>_conf` RPC); `inst` is the instance index used to
/// disambiguate multiple copies of the same effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfxSlot {
    #[serde(rename = "type")]
    pub type_id: u32,
    pub inst: u32,
}

impl AfxSlot {
    pub const fn new(type_id: u32, inst: u32) -> Self {
        Self { type_id, inst }
    }
}

/// Effect-type ids observed during capture #8. Useful for human
/// readability; not exhaustive — the device supports many more.
#[allow(non_upper_case_globals)]
pub mod effect_type {
    pub const Neve1073: u32 = 7;
    pub const Api550: u32 = 8;
    pub const Altec436c: u32 = 35;
    pub const GyratecIx: u32 = 43;
    pub const Rd47: u32 = 47;
    pub const AntaresAutotune: u32 = 52;
    pub const AntelopeTremolo: u32 = 53;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::envelope::ClientCall;

    #[test]
    fn roundtrip_typical_chain() {
        let call = ClientCall::<SetAfxOrder>::new(
            Args(
                0,
                vec![
                    AfxSlot::new(effect_type::AntelopeTremolo, 0),
                    AfxSlot::new(effect_type::Api550, 0),
                    AfxSlot::new(effect_type::Altec436c, 0),
                ],
            ),
            EmptyKwargs {},
        );
        let s = serde_json::to_string(&call).unwrap();
        assert!(s.contains(r#""type":53"#));
        assert!(s.contains(r#""type":8"#));
        assert!(s.contains(r#""type":35"#));
    }
}
