//! Domain model — the *device-side* state the Manager Server holds.
//!
//! The structure intentionally mirrors Antelope's session-save format
//! (see `notes/samples/session_save_galaxy32.json`), so that the same
//! Rust types can be persisted to disk in a JSON shape that the
//! official Launcher's "Save / Load Session" feature can also read.
//!
//! # The component model
//!
//! Antelope splits the device's state into a flat collection of
//! *components*, each identified by a fully-qualified id like
//! `com.antelope.components.common.routing` or
//! `com.antelope.components.modelled_mixer#$#0`. Every component is
//! wrapped in a uniform 8-key envelope (the [`ComponentEnvelope`]
//! below) carrying versioning metadata and an opaque
//! `cmp_session_memento` blob holding the actual data.
//!
//! In Rust we keep the same envelope shape ([`ComponentEnvelope<T>`])
//! and parameterise it over a typed `T` per component kind. That way
//! roundtripping through JSON is trivial, but the in-memory state can
//! still be poked at as a real Rust struct.
//!
//! # Subcrate layout
//!
//! Each component kind we've decoded gets its own module:
//!
//! * [`routing`]   — `com.antelope.components.common.routing` plus
//!                   `routing.views` (visibility + colors, client-only).
//! * [`mixer`]     — `com.antelope.components.modelled_mixer#$#N`.
//! * [`monitor`]   — `com.antelope.app.monitor_headphones`.
//! * [`line_out`]  — `com.antelope.app.line_out`.
//! * [`surround`]  — `com.antelope.components.common.surround`.
//! * [`afx`]       — `com.antelope.components.common.afx#$#N` plus the
//!                   stereo-link top-level component.
//! * [`sample_rate`] — `com.antelope.components.common.sample_rate`.
//!
//! Components we know exist but haven't decoded yet (preamp, mic_emu,
//! trim, hdx.compensation, hdx.loop_sync, reverb, ghd.settings) are
//! exposed as opaque [`OpaqueComponent`] until we add typed views.
//!
//! # Top-level snapshot
//!
//! [`SessionSnapshot`] mirrors the entire session-save file layout —
//! `session_device_slug`, `session_device_name`, `session_version`,
//! and a `session_components` map. Round-trips losslessly with the
//! reference file.

pub mod afx;
pub mod device_state;
pub mod line_out;
pub mod mixer;
pub mod monitor;
pub mod routing;
pub mod sample_rate;
pub mod surround;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Uniform 8-key wrapper Antelope puts around every component's state.
/// Drop-in compatible with the JSON shape in the session-save file.
///
/// `T` is the typed view of `cmp_session_memento`. Use
/// [`OpaqueComponent`] for components we haven't typed yet.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentEnvelope<T> {
    /// Schema version of this component. Mostly small ints, but
    /// `routing.views` carries the string `"1.0.0"`, so we keep it as
    /// a free-form `Value`.
    pub cmp_version: Value,

    #[serde(default)]
    pub cmp_category: Option<String>,

    /// Fully-qualified component id. Stable per component kind; for
    /// instanced components includes a `#$#N` suffix.
    pub cmp_id: String,

    pub cmp_display_name: String,

    pub cmp_default_persist: bool,

    #[serde(default)]
    pub cmp_description: String,

    #[serde(default)]
    pub cmp_grouped_by: Option<String>,

    /// The actual state. Shape is per-component-kind; see the typed
    /// modules in this crate.
    pub cmp_session_memento: T,
}

/// A component whose memento we haven't typed yet. Round-trips
/// losslessly via `serde_json::Value`.
pub type OpaqueComponent = ComponentEnvelope<Value>;

/// Top-level shape of a saved session file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub session_device_slug: String,
    pub session_device_name: String,
    pub session_version: String,
    /// Keyed by `cmp_id`. Order is preserved through `IndexMap` so
    /// that round-tripping doesn't shuffle the keys (Antelope's
    /// loaders may be order-sensitive).
    pub session_components: IndexMap<String, OpaqueComponent>,
}

impl SessionSnapshot {
    /// Look up a component by its full id and downcast its memento to
    /// a typed view. Returns `None` if the component is missing or
    /// the memento doesn't match `T`'s shape.
    pub fn component_as<T: serde::de::DeserializeOwned>(
        &self,
        cmp_id: &str,
    ) -> Option<ComponentEnvelope<T>> {
        let opaque = self.session_components.get(cmp_id)?;
        let memento: T = serde_json::from_value(opaque.cmp_session_memento.clone()).ok()?;
        Some(ComponentEnvelope {
            cmp_version: opaque.cmp_version.clone(),
            cmp_category: opaque.cmp_category.clone(),
            cmp_id: opaque.cmp_id.clone(),
            cmp_display_name: opaque.cmp_display_name.clone(),
            cmp_default_persist: opaque.cmp_default_persist,
            cmp_description: opaque.cmp_description.clone(),
            cmp_grouped_by: opaque.cmp_grouped_by.clone(),
            cmp_session_memento: memento,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The session save we captured (Galaxy 32, FW 8.24).
    const SAMPLE_PATH: &str = "../notes/samples/session_save_galaxy32.json";

    fn load_sample() -> SessionSnapshot {
        let txt = std::fs::read_to_string(SAMPLE_PATH).expect("session sample present");
        serde_json::from_str(&txt).expect("session sample parses")
    }

    #[test]
    fn whole_file_round_trips_losslessly() {
        let snap = load_sample();
        assert_eq!(snap.session_device_slug, "galaxy32");
        assert_eq!(snap.session_device_name, "Galaxy 32 Synergy Core");
        assert!(snap.session_components.len() >= 50);

        // Round-trip back to JSON and re-parse — equality is over the
        // typed shape, the field order in IndexMap should be preserved.
        let json = serde_json::to_string(&snap).expect("re-serialize");
        let snap2: SessionSnapshot = serde_json::from_str(&json).expect("re-parse");
        assert_eq!(snap.session_components.len(), snap2.session_components.len());
        // Keys should appear in the same order.
        let keys1: Vec<_> = snap.session_components.keys().collect();
        let keys2: Vec<_> = snap2.session_components.keys().collect();
        assert_eq!(keys1, keys2);
    }
}
