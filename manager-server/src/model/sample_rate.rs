//! `com.antelope.components.common.sample_rate`.
//!
//! ```json
//! { "source": <int>, "rate": <int> }
//! ```
//!
//! Wire counterparts: `set_samp_rate` (payload_id 3),
//! `set_sync_source` (payload_id 4).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SampleRate {
    /// Sync-source index. Indices into the device-specific
    /// sync-source list (internal, word clock, ADAT 1/2, S/PDIF,
    /// MADI 1/2, USB, …).
    pub source: u32,
    /// Sample-rate index or value. Schema declares it as an integer;
    /// units (Hz vs. enum index) TBD.
    pub rate: u32,
}
