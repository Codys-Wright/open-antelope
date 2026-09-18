//! `set_surround_global` — write the entire surround / monitor /
//! bass-management section in one call.
//!
//! Observed (capture #6): 143 calls during heavy editing of master,
//! crossover, and bass-management UI. Carries up to 27 top-level keys
//! plus a 16-element `crossover[]` array of nested objects.
//!
//! No positional args; everything lives in kwargs. The wire shape
//! mirrors the local component
//! `com.antelope.components.common.surround.cmp_session_memento`
//! one-to-one (see `notes/samples/session_save_galaxy32.json`).

use super::{EmptyArgs, RpcMethod};
use crate::model::surround::SurroundGlobal;

#[derive(Debug, Clone, Copy)]
pub struct SetSurroundGlobal;

impl RpcMethod for SetSurroundGlobal {
    const NAME: &'static str = "set_surround_global";
    const PAYLOAD_ID: Option<u8> = None;
    type Args = EmptyArgs;
    type Kwargs = SurroundGlobal;
}

pub type Kwargs = SurroundGlobal;
pub type Args = EmptyArgs;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::envelope::ClientCall;

    #[test]
    fn empty_args_serializes_to_empty_array() {
        let call = ClientCall::<SetSurroundGlobal>::new(EmptyArgs, SurroundGlobal::default());
        let s = serde_json::to_string(&call).unwrap();
        assert!(
            s.starts_with(r#"["set_surround_global",[],"#),
            "actual: {}",
            &s[..80.min(s.len())]
        );
    }
}
