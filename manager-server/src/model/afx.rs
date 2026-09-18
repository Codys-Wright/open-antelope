//! `com.antelope.components.common.afx[#$#N]`.
//!
//! There are two AFX-related component IDs:
//!
//! * **`com.antelope.components.common.afx`** — top-level "stereo
//!   linking" map. Keys are stringified rack indices (`"0"`..`"31"`),
//!   values are bools. Captured sample shows 32 entries → one
//!   stereo-link bool per AFX rack.
//!
//! * **`com.antelope.components.common.afx#$#0..31`** — 32 individual
//!   AFX rack instances. Each carries `{effects, daw_slots, VERSION}`.
//!
//! We keep both `effects` and `daw_slots` as opaque `Value` until we
//! capture an AFX2DAW session and learn the full effect-rack schema.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One of 32 AFX racks (Afx1..Afx32).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AfxRack {
    /// Inserted-effect chain. Schema TBD until AFX2DAW capture.
    pub effects: Value,
    /// DAW-side slot mapping (Pro Tools / Logic plugin host).
    pub daw_slots: Value,
    /// Schema version of this AFX rack instance.
    #[serde(rename = "VERSION")]
    pub version: Value,
}

/// `com.antelope.components.common.afx` — top-level stereo linking
/// map. Antelope keys this as a JSON object with string indices.
pub type AfxStereoLinking = indexmap::IndexMap<String, bool>;
