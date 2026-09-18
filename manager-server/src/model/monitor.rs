//! `com.antelope.app.monitor_headphones`.
//!
//! ```json
//! { "volumes": <int>, "dims": <int>,
//!   "mutes":   <int>, "monos": <int> }
//! ```
//!
//! In the captured Galaxy 32 session save these are **scalars**, not
//! arrays — one value per "output kind." On a device with multiple
//! monitor pairs the same component may use arrays; we keep both
//! shapes supported via [`ScalarOrVec`].
//!
//! The corresponding wire RPCs are `set_volume` / `set_dim` /
//! `set_mute` / `set_mono`, all with positional `[output_id, value]`.
//! `output_id` distinguishes which kind of monitor output (main,
//! headphone 1, headphone 2, …) on devices that have more than one.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MonitorHeadphones {
    pub volumes: ScalarOrVec<u16>,
    pub dims: ScalarOrVec<u8>,
    pub mutes: ScalarOrVec<u8>,
    pub monos: ScalarOrVec<u8>,
}

/// Field that may serialise as either a single scalar or an array,
/// depending on whether the device has one or many such outputs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ScalarOrVec<T> {
    Scalar(T),
    Vec(Vec<T>),
}

impl<T: Default> Default for ScalarOrVec<T> {
    fn default() -> Self {
        ScalarOrVec::Scalar(T::default())
    }
}

impl<T: Copy> ScalarOrVec<T> {
    pub fn get(&self, idx: usize) -> Option<T> {
        match self {
            ScalarOrVec::Scalar(v) if idx == 0 => Some(*v),
            ScalarOrVec::Scalar(_) => None,
            ScalarOrVec::Vec(v) => v.get(idx).copied(),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            ScalarOrVec::Scalar(_) => 1,
            ScalarOrVec::Vec(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::super::SessionSnapshot;
    use super::*;

    const SAMPLE_PATH: &str = "../notes/samples/session_save_galaxy32.json";

    #[test]
    fn monitor_decodes() {
        let txt = std::fs::read_to_string(SAMPLE_PATH).unwrap();
        let snap: SessionSnapshot = serde_json::from_str(&txt).unwrap();
        let env = snap
            .component_as::<MonitorHeadphones>("com.antelope.app.monitor_headphones")
            .expect("monitor_headphones component present");
        let m = &env.cmp_session_memento;
        assert_eq!(m.volumes.len(), 1);
        assert_eq!(m.volumes.get(0), Some(31));
    }

    #[test]
    fn array_form_also_decodes() {
        let json = r#"{"volumes":[10,20,30],"dims":[0,1,0],"mutes":[0,0,0],"monos":[0,0,0]}"#;
        let m: MonitorHeadphones = serde_json::from_str(json).unwrap();
        assert_eq!(m.volumes.len(), 3);
        assert_eq!(m.volumes.get(2), Some(30));
    }
}
