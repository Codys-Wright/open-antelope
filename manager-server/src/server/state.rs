//! Shared mutable state held by every connection task and the
//! announcer.
//!
//! For now this is a single struct guarded by an `RwLock`. Once we
//! start fanning `auto_send_notification` writes out to multiple
//! subscribers, this will grow per-connection mailboxes and a
//! broadcast channel. Keep it simple until we need more.

use std::sync::Arc;

use tokio::sync::RwLock;
use uuid::Uuid;

use crate::model::device_state::CyclicDeviceState115;
use crate::server::ServerConfig;

/// Server-wide shared state.
pub struct SharedState {
    pub admin_uuid: Uuid,
    pub control_uuid: Uuid,
    pub server_version: String,
    pub device_name: String,

    /// The full cyclic master-state snapshot pushed to every
    /// subscriber at ~10 Hz. Wrapped in an `RwLock` so a future
    /// mutator (e.g. an actual driver feeding values) can update it
    /// without blocking pushers.
    pub master_state: Arc<RwLock<CyclicDeviceState115>>,

    /// Last seq value broadcast on cmd-115 cyclic frames. Advances
    /// only on writes to fields in this report class — see
    /// `notes/2026-05-05_capture-5_strip-buttons.md`.
    pub master_seq: Arc<RwLock<u64>>,
}

impl SharedState {
    pub fn new(_cfg: &ServerConfig) -> Self {
        Self {
            admin_uuid: Uuid::new_v4(),
            control_uuid: Uuid::new_v4(),
            server_version: env!("CARGO_PKG_VERSION").into(),
            device_name: "Galaxy32".into(),
            master_state: Arc::new(RwLock::new(default_master_state())),
            master_seq: Arc::new(RwLock::new(0)),
        }
    }
}

/// A defaults-everywhere snapshot of [`CyclicDeviceState115`]. Used
/// while we have no real driver to source values from. Field shape
/// matches what we observed Antelope's server emit on an idle Galaxy
/// 32, so the official Launcher should be willing to render it.
fn default_master_state() -> CyclicDeviceState115 {
    use serde_json::json;
    serde_json::from_value(json!({
        "current_preset": 0,
        "power_on": 1,
        "reserved": 0,
        "usb_mode": 0,
        "device_updated": 0,
        "oven": 0,
        "locked": 1,
        "locked_atomic": 0,
        "comp_present": 0,
        "madi_present": 0,
        "adat_present": 0,
        "spdif_present": 0,
        "dlink1_present": 0,
        "base_index": 2,
        "us_pull_mode": 0,
        "eu_pull_mode": 0,
        "sync_source": 0,
        "freq_left": 0,
        "freq_right": 0,
        "level": 0,
        "mute_left": 0,
        "mute_right": 0,
        "sync_freq_hi": 0,
        "sync_freq_mid": 0,
        "sync_freq_low": 0,
        "adc_trim": 0,
        "monitor_out": 0,
        "monitor_trim": 0,
        "spdif_src": 0,
        "lock_sync_src": 0,
        "mon_b_trim": 0,
        "line_out_trim": 0,
        "brightness": 100,
        "adat_avail_channels": 8,
        "volumes_and_mutes": [],
        "preamp_gains": [0,0,0,0,0,0,0,0,0,0,0,0],
        "preamps": [],
        "tb_mic_type": 0,
        "hp1_enabled": 0,
        "hp2_enabled": 0,
        "mon_a_enabled": 0,
        "mon_b_enabled": 0,
        "talkback_on": 0,
        "reserved2": 0,
        "tb_mic_volume": 0,
        "adat_gains": [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
        "spdif_gains": [0, 0],
        "dc_coupled": 0,
        "madi_avail_channels": 64,
        "madi1_in_smux": 0,
        "madi1_out_smux": 0,
        "madi2_in_smux": 0,
        "madi2_out_smux": 0,
        "adat1_in_smux": 0,
        "adat1_out_smux": 0,
        "adat2_in_smux": 0,
        "adat2_out_smux": 0,
        "hdx_control": 0,
        "hdx_emulators": [0, 0],
        "loop_sync_in": 0,
        "loop_sync_enabled": 0,
        "loop_sync_master": 0,
        "loop_sync_out": 0,
        "reserved3": 0,
        "hdx_comp_indicators": [0, 0],
        "hdx_sync_counter": 0,
        "dante_avail_channels": 64,
        "dc_coupled_outputs": 0,
        "hard_mute": 0,
        "reserved4": vec![0u32; 32],
        "pm_bank_src": [0, 0, 0, 0],
        "peaks_meters_a": vec![96u32; 32],
        "peaks_mixer": vec![96u32; 32],
        "peaks_meters_b": vec![96u32; 32],
        "peaks_adat": vec![96u32; 8],
        "reserved5": vec![96u32; 4],
        "peaks_spdif": [96, 96],
        "peaks_reverb": [],
        "afx_meters": {"data": []}
    }))
    .expect("default master state schema matches CyclicDeviceState115")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_master_state_is_well_formed() {
        let s = default_master_state();
        assert_eq!(s.power_on, 1);
        assert_eq!(s.brightness, 100);
        assert_eq!(s.adat_gains.len(), 16);
    }
}
