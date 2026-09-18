//! UDP multicast discovery envelope.
//!
//! The Manager Server emits one announce stream per network interface,
//! to multicast group `239.192.5.8:5008`, with a payload-declared cadence
//! of 500 ms. There are exactly two service types observed live:
//!
//! * `_antelope_admin._tcp.local.`   — the server itself, TCP port 2029.
//! * `_antelope_control._tcp.local.` — one announce per attached device,
//!   TCP port 2030.
//!
//! Each announce datagram is one bare UTF-8 JSON object — **no length
//! prefix and no framing**, unlike the TCP control channel.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// IANA Organization-Local Scope multicast group used for Antelope
/// device discovery.
pub const MULTICAST_GROUP: &str = "239.192.5.8";

/// UDP destination port for discovery announces.
pub const MULTICAST_PORT: u16 = 5008;

/// DNS-SD-style service-type strings embedded in announce `type` fields.
pub mod service_types {
    pub const ADMIN: &str = "_antelope_admin._tcp.local.";
    pub const CONTROL: &str = "_antelope_control._tcp.local.";
}

/// Default announce interval (in milliseconds) advertised by the
/// official server. Each service type fires at this rate per interface.
pub const DEFAULT_INTERVAL_MS: f64 = 500.0;

/// One discovery announce. Maps verbatim to the JSON Antelope's server
/// puts on the wire.
///
/// The `properties` field's contents differ by service type — see
/// [`AdminProperties`] and [`ControlProperties`] for the typed views.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Announce {
    /// IP address the announce is bound to (this server's address on
    /// the outgoing interface). Not the device's IP.
    pub ip: String,

    /// TCP port a client should connect to in order to talk to this
    /// service. 2029 for admin, 2030 for control.
    pub port: u16,

    /// Service-instance UUID, stable while the same server process or
    /// device runs.
    pub uuid: Uuid,

    /// Human-readable name + DNS-SD-style fqdn suffix.
    pub name: String,

    /// Service type (one of [`service_types`]).
    #[serde(rename = "type")]
    pub service_type: String,

    /// Always `"TCP"` in observed traffic.
    pub protocol: String,

    /// Service-type-specific key/value bag. Use
    /// [`Announce::admin_properties`] / [`Announce::control_properties`]
    /// to view as typed structs.
    pub properties: Value,

    /// Re-announce interval in milliseconds. Observed: `500.0`.
    pub interval: f64,
}

impl Announce {
    pub fn admin_properties(&self) -> Result<AdminProperties, serde_json::Error> {
        serde_json::from_value(self.properties.clone())
    }

    pub fn control_properties(&self) -> Result<ControlProperties, serde_json::Error> {
        serde_json::from_value(self.properties.clone())
    }

    pub fn is_admin(&self) -> bool {
        self.service_type == service_types::ADMIN
    }

    pub fn is_control(&self) -> bool {
        self.service_type == service_types::CONTROL
    }
}

/// Properties block for `_antelope_admin._tcp.local.` announces.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct AdminProperties {
    pub server_version: String,
}

/// Properties block for `_antelope_control._tcp.local.` announces. One
/// per attached device.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ControlProperties {
    pub device_name: String,
    pub serial_number: String,
    pub hardware_version: String,
    pub firmware_version: String,
    /// Observed: `"Thunderbolt"`. Likely also `"USB"` / `"Ethernet"` on
    /// other devices.
    pub connection_type: String,
    /// Observed: `"app"`. Likely also `"recovery"` / `"standalone"`.
    pub mode: String,
    /// USB-style hex string (e.g. `"0x1d4b"`).
    pub vendor_id: String,
    /// USB-style hex string (e.g. `"0xa2d0"`).
    pub product_id: String,
    pub server_version: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real admin announce captured from a Galaxy 32 in capture #1.
    const ADMIN_SAMPLE: &str = r#"{"ip": "192.168.0.38", "port": 2029, "uuid": "682b2df0-d85b-4158-abba-1f5d48c69411", "name": "Admin: 192-168-0-38:2029 682b2df0-d85b-4158-abba-1f5d48c69411._antelope_admin._tcp.local.", "type": "_antelope_admin._tcp.local.", "protocol": "TCP", "properties": {"server_version": "1.8.19"}, "interval": 500.0}"#;

    /// Real control announce from the same capture.
    const CONTROL_SAMPLE: &str = r#"{"ip": "192.168.0.38", "port": 2030, "uuid": "676c783a-5f14-410f-b9f6-7c85f768f127", "name": "Galaxy32, SN: 4202524000109 uuid: 676c783a-5f14-410f-b9f6-7c85f768f127 address: 192-168-0-38:2030._antelope_control._tcp.local.", "type": "_antelope_control._tcp.local.", "protocol": "TCP", "properties": {"device_name": "Galaxy32", "serial_number": "4202524000109", "hardware_version": "11.4", "firmware_version": "8.24", "connection_type": "Thunderbolt", "mode": "app", "vendor_id": "0x1d4b", "product_id": "0xa2d0", "server_version": "1.8.19"}, "interval": 500.0}"#;

    #[test]
    fn admin_round_trips() {
        let a: Announce = serde_json::from_str(ADMIN_SAMPLE).unwrap();
        assert!(a.is_admin());
        assert_eq!(a.port, 2029);
        let props = a.admin_properties().unwrap();
        assert_eq!(props.server_version, "1.8.19");
    }

    #[test]
    fn control_round_trips() {
        let a: Announce = serde_json::from_str(CONTROL_SAMPLE).unwrap();
        assert!(a.is_control());
        assert_eq!(a.port, 2030);
        let props = a.control_properties().unwrap();
        assert_eq!(props.device_name, "Galaxy32");
        assert_eq!(props.firmware_version, "8.24");
        assert_eq!(props.connection_type, "Thunderbolt");
        assert_eq!(props.vendor_id, "0x1d4b");
    }
}
