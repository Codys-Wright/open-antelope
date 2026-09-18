//! `com.antelope.app.line_out`.
//!
//! ```json
//! { "volumes": [u16, ...], "mutes": [u8, ...] }
//! ```

use serde::{Deserialize, Serialize};

use super::monitor::ScalarOrVec;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LineOut {
    pub volumes: ScalarOrVec<u16>,
    pub mutes: ScalarOrVec<u8>,
}
