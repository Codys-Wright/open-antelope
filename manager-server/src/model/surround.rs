//! `com.antelope.components.common.surround` (= the bass-management /
//! monitor controller component).
//!
//! Mirrors the `set_surround_global` wire RPC's kwargs body byte-for-byte
//! (capture #6). Field order follows the captured sample. Unknown
//! fields are kept as `Value` so we can round-trip future server
//! versions that add keys.

use serde::{Deserialize, Serialize};

/// 16-channel monitor surround / bass-management config.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SurroundGlobal {
    pub channels_count: u8,
    pub lfe_index: u8,
    /// 10-element ubyte array. Specific channel-position encoding
    /// is TBD; observed default `[0,0,0,0,0,0,2,49,16,234]`.
    pub channel_order: Vec<u32>,

    #[serde(default)]
    pub pre_post_eq: u8,
    #[serde(default)]
    pub pre_post_meters: u8,
    #[serde(default)]
    pub filters_order: u8,

    /// 16-bit bitmap, one bit per crossover channel.
    #[serde(default)]
    pub enabled_bitmask: u32,
    #[serde(default)]
    pub mute_bitmask: u32,
    #[serde(default)]
    pub dim_bitmask: u32,

    #[serde(default)]
    pub equalizer_bypass: u8,
    #[serde(default)]
    pub total_delay_bypass: u8,
    #[serde(default)]
    pub global_delay_bypass: u8,
    #[serde(default)]
    pub global_delay: u32,

    /// Surround-section master gain. Observed range 490..600
    /// (~½-dB units across 45 dB).
    #[serde(default)]
    pub global_gain: u32,

    #[serde(default)]
    pub trim: i32,

    /// Master enable for the bass-management crossover network.
    #[serde(default)]
    pub crossover_enabled: u8,

    /// Shared / linked LFE-chain crossover settings.
    #[serde(default)]
    pub xlink_hp_freq: u32,
    #[serde(default)]
    pub xlink_hp_ftype: u8,
    #[serde(default)]
    pub xlink_hp_order: u8,
    #[serde(default)]
    pub xlink_hp_bypass: u8,
    #[serde(default)]
    pub xlink_lp_freq: u32,
    #[serde(default)]
    pub xlink_lp_ftype: u8,
    #[serde(default)]
    pub xlink_lp_order: u8,
    #[serde(default)]
    pub xlink_lp_bypass: u8,
    #[serde(default)]
    pub xlink_level: u32,

    /// Per-channel crossovers. 16 entries on Galaxy 32.
    #[serde(default)]
    pub crossover: Vec<Crossover>,

    /// Anything unrecognised — preserved for round-tripping future
    /// schema versions.
    #[serde(flatten)]
    pub extra: indexmap::IndexMap<String, serde_json::Value>,
}

impl Default for SurroundGlobal {
    fn default() -> Self {
        Self {
            channels_count: 0,
            lfe_index: 0,
            channel_order: Vec::new(),
            pre_post_eq: 0,
            pre_post_meters: 0,
            filters_order: 0,
            enabled_bitmask: 0,
            mute_bitmask: 0,
            dim_bitmask: 0,
            equalizer_bypass: 0,
            total_delay_bypass: 0,
            global_delay_bypass: 0,
            global_delay: 0,
            global_gain: 0,
            trim: 0,
            crossover_enabled: 0,
            xlink_hp_freq: 0,
            xlink_hp_ftype: 0,
            xlink_hp_order: 0,
            xlink_hp_bypass: 0,
            xlink_lp_freq: 0,
            xlink_lp_ftype: 0,
            xlink_lp_order: 0,
            xlink_lp_bypass: 0,
            xlink_level: 0,
            crossover: Vec::new(),
            extra: indexmap::IndexMap::new(),
        }
    }
}

/// One per-channel crossover slot.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Crossover {
    pub lp_bypass: u8,
    pub lp_freq: u32,
    pub lp_ftype: u8,
    pub lp_order: u8,
    pub hp_bypass: u8,
    pub hp_freq: u32,
    pub hp_ftype: u8,
    pub hp_order: u8,
    /// Per-channel level. Observed range 360..600 in capture #6 — the
    /// user dragged channel level sliders.
    pub level: u32,
    pub mute: u8,
}

#[cfg(test)]
mod tests {
    use super::super::SessionSnapshot;
    use super::*;

    const SAMPLE_PATH: &str = "../notes/samples/session_save_galaxy32.json";

    #[test]
    fn surround_decodes_from_session() {
        let txt = std::fs::read_to_string(SAMPLE_PATH).unwrap();
        let snap: SessionSnapshot = serde_json::from_str(&txt).unwrap();
        let env = snap
            .component_as::<SurroundGlobal>("com.antelope.components.common.surround")
            .expect("surround component present");
        let s = env.cmp_session_memento;
        // 16 crossover slots on Galaxy 32.
        assert_eq!(s.crossover.len(), 16);
        // Default crossover frequency is 80 Hz on both HP and LP.
        for cx in &s.crossover {
            assert_eq!(cx.hp_freq, 80);
            assert_eq!(cx.lp_freq, 80);
        }
    }
}
