//! Device backends: where reports go to and come from.
//!
//! A backend is started once and hands back a [`DeviceLink`]: a pair of
//! channels carrying whole reports (no `PCIe` header, no segmentation).
//! The engine ([`crate::engine`]) does everything protocol-level on top.
//!
//! - [`galaxy::GalaxyBackend`]: the real device through `/dev/galaxyN`
//!   (the `snd_galaxy` kernel driver).
//! - [`fake::FakeBackend`]: a simulated Galaxy 32 for tests and for running
//!   clients without hardware.

pub mod fake;
pub mod galaxy;

use tokio::sync::mpsc;

/// Reports to and from a device.
pub struct DeviceLink {
    /// Reports to write. Each is one whole report (header + contents).
    pub to_device: mpsc::Sender<Vec<u8>>,
    /// Reports the device sent (segments are passed through as received).
    /// Closes when the device goes away.
    pub from_device: mpsc::Receiver<Vec<u8>>,
}

/// A source of [`DeviceLink`]s.
pub trait DeviceBackend: Send {
    /// For logs and the admin status text.
    fn describe(&self) -> String;

    /// `connection_type` announced to clients.
    fn connection_type(&self) -> &'static str {
        "Thunderbolt"
    }

    /// USB-style ids announced to clients (`vendor_id`, `product_id`).
    fn ids(&self) -> (u16, u16) {
        (0x1d4b, 0xa2d0)
    }

    /// Open the device and start moving reports. Call inside a tokio runtime.
    fn start(self: Box<Self>) -> std::io::Result<DeviceLink>;
}

/// Whether `report` may reach the device under `--read-only`: a 0x74 get
/// and nothing else. The engine enforces the stricter, name-aware rule
/// ([`crate::codec::Request::is_pure_read`]); backends repeat this check so
/// that no other code path can write.
pub fn read_only_allows(report: &[u8]) -> bool {
    crate::codec::Header::parse(report).is_some_and(|h| h.id == crate::codec::report::ID_GET)
}
