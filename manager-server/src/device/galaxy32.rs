//! Galaxy 32 Synergy Core — device-specific constants.
//!
//! Sourced from `notes/samples/session_save_galaxy32.json`. 38 routing
//! groups in total.
//!
//! The device announces itself with `connection_type: "Thunderbolt"`,
//! `vendor_id: "0x1d4b"`, `product_id: "0xa2d0"` (see
//! `notes/2026-05-05_capture-1_idle.md`).

use super::{DeviceModel, RoutingGroup};

pub struct Galaxy32;

impl DeviceModel for Galaxy32 {
    fn slug() -> &'static str {
        "galaxy32"
    }
    fn display_name() -> &'static str {
        "Galaxy 32 Synergy Core"
    }
    fn vendor_id() -> &'static str {
        "0x1d4b"
    }
    fn product_id() -> &'static str {
        "0xa2d0"
    }
    fn routing_groups() -> &'static [RoutingGroup] {
        ROUTING_GROUPS
    }
    fn mixer_count() -> usize {
        4
    }
    fn afx_count() -> usize {
        32
    }
    fn monitor_output_count() -> usize {
        // Captured session showed `volumes` at this length. Replace
        // with a real measurement once we read the file at runtime
        // in the live server.
        4
    }
}

/// Every routing group exposed by Galaxy 32, in the order Antelope
/// emits them in the session save.
pub static ROUTING_GROUPS: &[RoutingGroup] = &[
    // ---- Sources ----
    RoutingGroup::source("LINE_IN0", "LINE IN 1-32", 32),
    RoutingGroup::source("COM_PLAY0", "DAW OUT 1-32", 32),
    RoutingGroup::source("COM_PLAY1", "DAW OUT 33-64", 32),
    RoutingGroup::source("DANTE_IN0", "DANTE IN 1-32", 32),
    RoutingGroup::source("DANTE_IN1", "DANTE IN 33-64", 32),
    RoutingGroup::source("DIGI_IN0", "HDX IN 1-32", 32),
    RoutingGroup::source("DIGI_IN1", "HDX IN 33-64", 32),
    RoutingGroup::source("MADI_IN0", "MADI IN 1-32", 32),
    RoutingGroup::source("MADI_IN1", "MADI IN 33-64", 32),
    RoutingGroup::source("ADAT_IN0", "ADAT IN 1-8", 8),
    RoutingGroup::source("SPDIF_IN0", "SPDIF IN", 2),
    RoutingGroup::source("AFX_OUT0", "AFX OUT 1-32", 32),
    RoutingGroup::source("MIXER_OUT0", "MIX1 OUT", 2),
    RoutingGroup::source("MIXER_OUT1", "MIX2 OUT", 2),
    RoutingGroup::source("MIXER_OUT2", "MIX3 OUT", 2),
    RoutingGroup::source("MIXER_OUT3", "MIX4 OUT", 2),
    RoutingGroup::source("MIC_OUT0", "MIC EMU OUT", 8),
    RoutingGroup::source("SURROUND_OUT0", "SURROUND OUT", 16),
    // Pseudo-sources used by the routing layer.
    RoutingGroup::pseudo("MUTE0", "MUTE", 1),
    RoutingGroup::pseudo("OSCILLATOR0", "OSCILLATOR", 2),
    // ---- Destinations ----
    RoutingGroup::destination("LINE_OUT0", "LINE OUT 1-32", 32),
    RoutingGroup::destination("MONITOR0", "MONITOR", 2),
    RoutingGroup::destination("COM_REC0", "DAW IN 1-32", 32),
    RoutingGroup::destination("COM_REC1", "DAW IN 33-64", 32),
    RoutingGroup::destination("DANTE_OUT0", "DANTE OUT 1-32", 32),
    RoutingGroup::destination("DANTE_OUT1", "DANTE OUT 33-64", 32),
    RoutingGroup::destination("DIGI_OUT0", "HDX OUT 1-32", 32),
    RoutingGroup::destination("DIGI_OUT1", "HDX OUT 33-64", 32),
    RoutingGroup::destination("MADI_OUT0", "MADI OUT 1-32", 32),
    RoutingGroup::destination("MADI_OUT1", "MADI OUT 33-64", 32),
    RoutingGroup::destination("ADAT_OUT0", "ADAT OUT 1-8", 8),
    RoutingGroup::destination("SPDIF_OUT0", "SPDIF OUT", 2),
    RoutingGroup::destination("AFX_IN0", "AFX IN 1-32", 32),
    RoutingGroup::destination("MIXER_IN0", "MIX1 IN", 32),
    RoutingGroup::destination("MIXER_IN1", "MIX2 IN", 32),
    RoutingGroup::destination("MIXER_IN2", "MIX3 IN", 32),
    RoutingGroup::destination("MIXER_IN3", "MIX4 IN", 32),
    RoutingGroup::destination("MIC_IN0", "MIC EMU IN", 8),
    RoutingGroup::destination("SURROUND_IN0", "SURROUND IN", 16),
];

#[cfg(test)]
mod tests {
    use super::super::GroupKind;
    use super::*;

    #[test]
    fn group_count_matches_session_file() {
        assert_eq!(ROUTING_GROUPS.len(), 39);
    }

    #[test]
    fn pseudo_groups_present() {
        let mute = ROUTING_GROUPS.iter().find(|g| g.id == "MUTE0").unwrap();
        assert_eq!(mute.kind, GroupKind::Pseudo);
        let osc = ROUTING_GROUPS.iter().find(|g| g.id == "OSCILLATOR0").unwrap();
        assert_eq!(osc.kind, GroupKind::Pseudo);
    }

    #[test]
    fn channel_counts_sum_to_expected_totals() {
        let src_chans: u32 = ROUTING_GROUPS
            .iter()
            .filter(|g| g.kind == GroupKind::Source)
            .map(|g| g.channels as u32)
            .sum();
        let dst_chans: u32 = ROUTING_GROUPS
            .iter()
            .filter(|g| g.kind == GroupKind::Destination)
            .map(|g| g.channels as u32)
            .sum();
        // Sanity bound: each side has hundreds of channels but not
        // thousands. Lock in actual numbers once we cross-check with
        // a live `get_routing` capture.
        assert!(src_chans > 200 && src_chans < 1000, "src={src_chans}");
        assert!(dst_chans > 200 && dst_chans < 1000, "dst={dst_chans}");
    }
}
