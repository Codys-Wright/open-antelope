//! UDP multicast announcer.
//!
//! Emits one admin announce + one control announce every 500 ms to
//! `239.192.5.8:5008`. Source IP is the configured `bind_ip`. For now
//! we send only on the *default* interface — multi-interface
//! emission (capture #1 showed the official server announces on all
//! four available interfaces simultaneously) is a future
//! enhancement.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::net::UdpSocket;
use tracing::{debug, info};

use crate::protocol::discovery::{
    service_types, AdminProperties, Announce, ControlProperties, DEFAULT_INTERVAL_MS,
};
use crate::server::{state::SharedState, ServerConfig};

const ANNOUNCE_PERIOD_MS: u64 = DEFAULT_INTERVAL_MS as u64;

pub async fn run(cfg: ServerConfig, state: Arc<SharedState>) -> Result<()> {
    let socket = UdpSocket::bind("0.0.0.0:0")
        .await
        .context("bind UDP announcer socket")?;
    socket.set_multicast_loop_v4(true).ok();

    // Connect to discover the OS-chosen source IP for this multicast
    // route, then immediately disconnect so we can `send_to` the
    // group again.
    let bound_ip = match cfg.bind_ip {
        IpAddr::V4(ip) if !ip.is_unspecified() => IpAddr::V4(ip),
        _ => probe_outbound_ip(cfg.multicast_addr).await.unwrap_or(cfg.bind_ip),
    };

    info!(
        target = %cfg.multicast_addr,
        period_ms = ANNOUNCE_PERIOD_MS,
        bound_ip = %bound_ip,
        "announcer started"
    );

    let mut ticker = tokio::time::interval(Duration::from_millis(ANNOUNCE_PERIOD_MS));
    loop {
        ticker.tick().await;
        let admin = build_admin(&cfg, &state, bound_ip);
        let control = build_control(&cfg, &state, bound_ip);
        for ann in [&admin, &control] {
            let body = serde_json::to_vec(ann).context("serialize announce")?;
            if let Err(e) = socket.send_to(&body, cfg.multicast_addr).await {
                debug!(error = %e, "announce send failed (continuing)");
            }
        }
    }
}

fn build_admin(cfg: &ServerConfig, state: &SharedState, bound_ip: IpAddr) -> Announce {
    let port = cfg.admin_listen.port();
    let name = format!(
        "Admin: {ip_dashes}:{port} {uuid}.{ty}",
        ip_dashes = ip_dashed(&bound_ip),
        uuid = state.admin_uuid,
        ty = service_types::ADMIN,
    );
    Announce {
        ip: bound_ip.to_string(),
        port,
        uuid: state.admin_uuid,
        name,
        service_type: service_types::ADMIN.into(),
        protocol: "TCP".into(),
        properties: serde_json::to_value(AdminProperties {
            server_version: state.server_version.clone(),
        })
        .unwrap(),
        interval: DEFAULT_INTERVAL_MS,
    }
}

fn build_control(cfg: &ServerConfig, state: &SharedState, bound_ip: IpAddr) -> Announce {
    let port = cfg.control_listen.port();
    let name = format!(
        "{dev}, SN: {sn} uuid: {uuid} address: {ip_dashes}:{port}.{ty}",
        dev = cfg.device_name,
        sn = "0000000000000",
        uuid = state.control_uuid,
        ip_dashes = ip_dashed(&bound_ip),
        ty = service_types::CONTROL,
    );
    Announce {
        ip: bound_ip.to_string(),
        port,
        uuid: state.control_uuid,
        name,
        service_type: service_types::CONTROL.into(),
        protocol: "TCP".into(),
        properties: serde_json::to_value(ControlProperties {
            device_name: cfg.device_name.clone(),
            serial_number: "0000000000000".into(),
            hardware_version: "0.0".into(),
            firmware_version: "0.0".into(),
            connection_type: "Thunderbolt".into(),
            mode: "app".into(),
            vendor_id: "0x1d4b".into(),
            product_id: "0xa2d0".into(),
            server_version: state.server_version.clone(),
        })
        .unwrap(),
        interval: DEFAULT_INTERVAL_MS,
    }
}

fn ip_dashed(ip: &std::net::IpAddr) -> String {
    ip.to_string().replace('.', "-")
}

/// Connect a UDP socket to the multicast destination so the OS picks
/// the right source interface, then return the local IP it chose.
async fn probe_outbound_ip(target: std::net::SocketAddr) -> Option<IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").await.ok()?;
    s.connect(target).await.ok()?;
    Some(s.local_addr().ok()?.ip())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::discovery::Announce;

    #[test]
    fn admin_announce_round_trips() {
        let cfg = ServerConfig::default();
        let state = SharedState::new(&cfg);
        let ann = build_admin(&cfg, &state, "127.0.0.1".parse().unwrap());
        let s = serde_json::to_string(&ann).unwrap();
        let back: Announce = serde_json::from_str(&s).unwrap();
        assert!(back.is_admin());
        assert_eq!(back.ip, "127.0.0.1");
    }

    #[test]
    fn control_announce_round_trips() {
        let cfg = ServerConfig::default();
        let state = SharedState::new(&cfg);
        let ann = build_control(&cfg, &state, "192.168.1.1".parse().unwrap());
        let s = serde_json::to_string(&ann).unwrap();
        let back: Announce = serde_json::from_str(&s).unwrap();
        assert!(back.is_control());
        assert_eq!(back.port, 2030);
        assert_eq!(back.ip, "192.168.1.1");
    }
}

/// Suppress unused-import warning for Ipv4Addr; kept here because
/// future multi-interface code will need it.
#[allow(dead_code)]
fn _ip4_marker() -> Ipv4Addr {
    Ipv4Addr::UNSPECIFIED
}
