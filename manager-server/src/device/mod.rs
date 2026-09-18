//! Per-device-model constants.
//!
//! While [`crate::model`] describes generic Antelope concepts (a
//! mixer, a surround section, a routing matrix), `device` encodes the
//! specific signal-flow graph of one *device model*. Galaxy 32, Galaxy
//! 64, Orion 32+, etc. each get their own module here.
//!
//! What lives here:
//!
//! * The full list of routing groups and their channel counts.
//! * The set of valid mixer ids, AFX rack ids, monitor outputs.
//! * USB/TB vendor + product ids (for future driver work).
//! * The default "factory" routing — what every channel is connected
//!   to before the user touches anything.

pub mod galaxy32;

pub use galaxy32::Galaxy32;

/// Trait every device-model definition implements.
///
/// Most of the data is exposed as `&'static [...]` slices so that
/// device modules can be entirely `const`. Anything dynamic (e.g.
/// firmware-version-dependent quirks) goes elsewhere.
pub trait DeviceModel {
    /// `slug` field from the session save (e.g. `"galaxy32"`).
    fn slug() -> &'static str;

    /// Display name (e.g. `"Galaxy 32 Synergy Core"`).
    fn display_name() -> &'static str;

    /// USB-style hex VID, e.g. `"0x1d4b"`.
    fn vendor_id() -> &'static str;

    /// USB-style hex PID, e.g. `"0xa2d0"`.
    fn product_id() -> &'static str;

    /// All routing groups (sources + destinations + pseudo-groups).
    fn routing_groups() -> &'static [RoutingGroup];

    /// Number of modelled mixers (4 on Galaxy 32).
    fn mixer_count() -> usize;

    /// Number of AFX racks (32 on Galaxy 32).
    fn afx_count() -> usize;

    /// Number of monitor + headphones outputs (size of
    /// `monitor_headphones.volumes` array).
    fn monitor_output_count() -> usize;
}

/// One entry in the device's routing-group catalog.
#[derive(Debug, Clone, Copy)]
pub struct RoutingGroup {
    pub id: &'static str,
    pub name: &'static str,
    pub channels: u16,
    pub kind: GroupKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupKind {
    /// Pure source bank (channels can only feed other groups, never
    /// be `connected_to` themselves).
    Source,
    /// Pure destination bank (each channel carries `connected_to`
    /// pointing at a source).
    Destination,
    /// Special pseudo-source (`MUTE0` for silence, `OSCILLATOR0` for
    /// signal generation).
    Pseudo,
}

impl RoutingGroup {
    pub const fn source(id: &'static str, name: &'static str, channels: u16) -> Self {
        Self {
            id,
            name,
            channels,
            kind: GroupKind::Source,
        }
    }
    pub const fn destination(id: &'static str, name: &'static str, channels: u16) -> Self {
        Self {
            id,
            name,
            channels,
            kind: GroupKind::Destination,
        }
    }
    pub const fn pseudo(id: &'static str, name: &'static str, channels: u16) -> Self {
        Self {
            id,
            name,
            channels,
            kind: GroupKind::Pseudo,
        }
    }
}
