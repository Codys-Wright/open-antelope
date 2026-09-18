//! `com.antelope.components.common.routing` and `…routing.views`.
//!
//! ## `routing` — the signal-flow graph
//!
//! ```json
//! { "version": 5,
//!   "routing_matrix": [
//!     { "group_id": "LINE_IN0", "group_name": "LINE IN 1-32",
//!       "channels": [ { "name": "1",
//!                       "uniqueid": "LINE_IN0CH1",
//!                       "connected_to": "MUTE0CH1" }, ... ] },
//!     ...
//!   ] }
//! ```
//!
//! Each `group` represents one signal *bank* (LINE_IN0, ADAT_IN0,
//! MIXER_OUT0, ...). Each *destination* channel carries a
//! `connected_to` field naming a single source uniqueid. The sentinel
//! `MUTE0CH1` (the lone channel of the `MUTE0` pseudo-group) means
//! "unconnected / silent."
//!
//! ## `routing.views` — visibility + colors (client-only)
//!
//! These never traverse the wire; they live purely in the client's
//! local state. We model them so our state files round-trip with
//! Launcher's, but the Manager Server reimpl can ignore them.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Routing {
    pub version: u32,
    pub routing_matrix: Vec<Group>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Group {
    /// Stable canonical id, e.g. `"LINE_IN0"` or `"MIXER_OUT3"`.
    pub group_id: String,

    /// Human-readable display name, e.g. `"LINE IN 1-32"`.
    pub group_name: String,

    pub channels: Vec<Channel>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Channel {
    /// User-editable label. Default is the channel number as a
    /// string, e.g. `"1"`. Renames update this.
    pub name: String,

    /// Stable canonical id, e.g. `"LINE_IN0CH1"`. Used by `connected_to`.
    pub uniqueid: String,

    /// `uniqueid` of the source feeding this destination, or
    /// `"MUTE0CH1"` for "no source" / silent. Source-only channels
    /// (e.g. `LINE_IN0CH1`) carry this field with `MUTE0CH1` as a
    /// placeholder; they are sources, not destinations.
    pub connected_to: String,
}

/// `com.antelope.components.common.routing.views` — visibility +
/// per-input colors. Client-side only.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RoutingViews {
    pub input_table: InputTable,
    /// Per-output visibility; one bool per output bank.
    pub output_table: Vec<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InputTable {
    /// Per-input visibility, one bool per input bank.
    pub hide_buttons: Vec<bool>,
    /// Hex color strings (`"#3399ff"` etc.) per input bank.
    pub colors: Vec<String>,
}

/// Reserved sentinel channel id used to mean "unconnected / silent."
pub const MUTE_SENTINEL: &str = "MUTE0CH1";

impl Channel {
    pub fn is_unrouted(&self) -> bool {
        self.connected_to == MUTE_SENTINEL
    }
}

#[cfg(test)]
mod tests {
    use super::super::SessionSnapshot;
    use super::*;

    const SAMPLE_PATH: &str = "../notes/samples/session_save_galaxy32.json";

    fn load() -> SessionSnapshot {
        let txt = std::fs::read_to_string(SAMPLE_PATH).unwrap();
        serde_json::from_str(&txt).unwrap()
    }

    #[test]
    fn routing_matrix_decodes() {
        let snap = load();
        let env = snap
            .component_as::<Routing>("com.antelope.components.common.routing")
            .expect("routing component present");
        assert!(!env.cmp_session_memento.routing_matrix.is_empty());

        // Sanity: LINE_IN0 group should be present and have 32 channels.
        let line_in = env
            .cmp_session_memento
            .routing_matrix
            .iter()
            .find(|g| g.group_id == "LINE_IN0")
            .expect("LINE_IN0 present");
        assert_eq!(line_in.channels.len(), 32);
        assert_eq!(line_in.channels[0].uniqueid, "LINE_IN0CH1");
    }

    #[test]
    fn routing_views_decodes() {
        let snap = load();
        let env = snap
            .component_as::<RoutingViews>("com.antelope.components.common.routing.views")
            .expect("routing.views component present");
        let v = &env.cmp_session_memento;
        // Captured sample had an 18-entry hide_buttons array.
        assert!(!v.input_table.hide_buttons.is_empty());
        assert_eq!(
            v.input_table.hide_buttons.len(),
            v.input_table.colors.len(),
            "one color per input"
        );
        // First color should look like a hex string.
        assert!(v.input_table.colors[0].starts_with('#'));
    }

}
