//! Cyclic device state for cmd 115 — the 79-field master state push
//! that the Manager Server emits ~10 Hz on every control connection
//! that has subscribed via `initialize_format`.
//!
//! Field set sourced from `notes/samples/cyclic_state_galaxy32_idle.json`
//! (Galaxy 32, FW 8.24, capture #2). Field order is preserved so that
//! re-serialisation matches Antelope's shape byte-for-byte.
//!
//! Where the inner shape of a field is uncertain (nested objects with
//! sparse field documentation, e.g. `peaks_reverb`, `afx_meters`),
//! we keep the value as opaque `Value` so the round-trip is lossless
//! even before we have the typed view.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Snapshot of master device state at one point in time. Each cyclic
/// frame on cmd 115 carries one of these as its `contents`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CyclicDeviceState115 {
    pub current_preset: u32,
    /// 0 = device off, 1 = on. Master power switch.
    pub power_on: u8,
    /// Antelope reserved field; always 0 in observations.
    pub reserved: u32,
    pub usb_mode: u32,
    /// Set when firmware notices a config change since the last
    /// `clear_update_flag` call. Launcher periodically clears it.
    pub device_updated: u8,
    pub oven: u8,
    /// Lock indicator — 1 when the device's clock is locked to a
    /// stable source, 0 when free-running / drifting.
    pub locked: u8,
    pub locked_atomic: u8,
    pub comp_present: u8,
    pub madi_present: u8,
    pub adat_present: u8,
    pub spdif_present: u8,
    pub dlink1_present: u8,
    pub base_index: u32,
    pub us_pull_mode: u8,
    pub eu_pull_mode: u8,
    /// Index into the device's sync-source list. Observed: 11 (some
    /// USB mode on Galaxy 32).
    pub sync_source: u32,
    pub freq_left: u32,
    pub freq_right: u32,
    /// Master level (top-level, separate from per-strip mixer level).
    pub level: u32,
    pub mute_left: u8,
    pub mute_right: u8,
    pub sync_freq_hi: u32,
    pub sync_freq_mid: u32,
    pub sync_freq_low: u32,
    pub adc_trim: i32,
    pub monitor_out: u32,
    pub monitor_trim: i32,
    pub spdif_src: u32,
    pub lock_sync_src: u8,
    pub mon_b_trim: i32,
    pub line_out_trim: i32,
    /// Front-panel brightness (0..100 observed).
    pub brightness: u8,
    pub adat_avail_channels: u32,

    /// Per-output volume + mute + dim + mono blob; one entry per
    /// monitor/headphone output. Inner shape includes
    /// `{volume, mute, dim, mono, volume_flag, ...}`.
    pub volumes_and_mutes: Vec<Value>,

    /// Preamp-gain array, one ubyte per preamp channel (12 entries
    /// observed on Galaxy 32, matching the front-panel preamp count).
    pub preamp_gains: Vec<u32>,

    /// Per-preamp config: `{pretype, phantom, hpf, phase_inv, ...}`.
    pub preamps: Vec<Value>,

    pub tb_mic_type: u32,
    pub hp1_enabled: u8,
    pub hp2_enabled: u8,
    pub mon_a_enabled: u8,
    pub mon_b_enabled: u8,
    pub talkback_on: u8,
    #[serde(rename = "reserved2")]
    pub reserved2: u32,
    pub tb_mic_volume: u32,

    pub adat_gains: Vec<u32>,
    pub spdif_gains: Vec<u32>,

    pub dc_coupled: u8,
    pub madi_avail_channels: u32,
    pub madi1_in_smux: u8,
    pub madi1_out_smux: u8,
    pub madi2_in_smux: u8,
    pub madi2_out_smux: u8,
    pub adat1_in_smux: u8,
    pub adat1_out_smux: u8,
    pub adat2_in_smux: u8,
    pub adat2_out_smux: u8,

    pub hdx_control: u32,
    pub hdx_emulators: Vec<u32>,
    pub loop_sync_in: u8,
    pub loop_sync_enabled: u8,
    pub loop_sync_master: u8,
    pub loop_sync_out: u8,
    #[serde(rename = "reserved3")]
    pub reserved3: u32,
    pub hdx_comp_indicators: Vec<u32>,
    pub hdx_sync_counter: u32,
    pub dante_avail_channels: u32,
    pub dc_coupled_outputs: u8,
    pub hard_mute: u8,

    /// Padding / reserved values. Length 32 in the captured sample.
    #[serde(rename = "reserved4")]
    pub reserved4: Vec<u32>,

    /// Peak-meter source selection per bank. 4 entries.
    pub pm_bank_src: Vec<u32>,

    /// Peak-meter readings — analog A bank.
    pub peaks_meters_a: Vec<u32>,
    pub peaks_mixer: Vec<u32>,
    pub peaks_meters_b: Vec<u32>,
    pub peaks_adat: Vec<u32>,
    #[serde(rename = "reserved5")]
    pub reserved5: Vec<u32>,
    pub peaks_spdif: Vec<u32>,
    /// Peaks for the reverb bus(es). Inner shape:
    /// `{in_peaks: [..], out_peaks: [..]}`.
    pub peaks_reverb: Vec<Value>,

    /// Per-AFX-rack meter blob. Inner shape: `{data: [..]}`.
    pub afx_meters: Value,

    /// Catch-all so future firmware versions adding fields don't
    /// break the round-trip.
    #[serde(flatten)]
    pub extra: indexmap::IndexMap<String, Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_PATH: &str = "../notes/samples/cyclic_state_galaxy32_idle.json";

    #[test]
    fn cyclic_state_decodes_and_roundtrips() {
        let raw = std::fs::read_to_string(SAMPLE_PATH).expect("cyclic sample present");
        let envelope: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let contents = envelope.get("contents").unwrap().clone();

        let state: CyclicDeviceState115 = serde_json::from_value(contents.clone()).unwrap();
        assert_eq!(state.power_on, 1);
        assert_eq!(state.locked, 1);
        assert_eq!(state.adat_present, 1);
        assert_eq!(state.brightness, 100);
        assert_eq!(state.adat_gains.len(), 16);
        assert_eq!(state.peaks_adat.len(), 8);
        assert_eq!(state.preamps.len(), 12);

        // Re-serialize and re-deserialize: should be lossless.
        let s = serde_json::to_string(&state).unwrap();
        let state2: CyclicDeviceState115 = serde_json::from_str(&s).unwrap();
        assert_eq!(state2.power_on, state.power_on);
        assert_eq!(state2.brightness, state.brightness);
        assert_eq!(state2.adat_gains, state.adat_gains);
        // No surprise extras left after typed fields claim everything we know.
        // (Some may show up here if the sample carries fields we haven't typed.)
    }
}
