//! Multicast beacon: Antelope's `BeaconServer`.
//!
//! Every 1/3 s, on every announce interface, one JSON datagram per service
//! to 239.192.5.8:5008 (TTL 1, loopback on), each carrying that interface's
//! address: the admin service always, the device's control service once the
//! handshake is done. With remote connections off only loopback is used.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use socket2::{Domain, Protocol, Socket, Type};
use tracing::{debug, info, warn};

use super::Shared;
use crate::protocol::discovery::{service_types, Announce, DEFAULT_INTERVAL_MS};

const PERIOD: Duration = Duration::from_millis(333);

fn dashed(ip: Ipv4Addr) -> String {
    ip.to_string().replace('.', "-")
}

pub fn admin_announce(shared: &Shared, ip: Ipv4Addr) -> Announce {
    Announce {
        ip: ip.to_string(),
        port: shared.admin_port,
        uuid: shared.admin_uuid,
        name: format!(
            "Admin: {}:{} {}.{}",
            dashed(ip),
            shared.admin_port,
            shared.admin_uuid,
            service_types::ADMIN
        ),
        service_type: service_types::ADMIN.into(),
        protocol: "TCP".into(),
        properties: json!({"server_version": shared.cfg.server_version}),
        interval: DEFAULT_INTERVAL_MS,
    }
}

/// `None` until the device handshake has completed.
pub fn control_announce(shared: &Shared, ip: Ipv4Addr) -> Option<Announce> {
    let port = shared.control_port()?;
    let info = shared.engine.device_info()?;
    Some(Announce {
        ip: ip.to_string(),
        port,
        uuid: shared.control_uuid,
        name: format!(
            "{}, SN: {} uuid: {} address: {}:{}.{}",
            info.device_name,
            info.serial_number,
            shared.control_uuid,
            dashed(ip),
            port,
            service_types::CONTROL
        ),
        service_type: service_types::CONTROL.into(),
        protocol: "TCP".into(),
        properties: json!({
            "device_name": info.device_name,
            "serial_number": info.serial_number,
            "hardware_version": info.hardware_version,
            "firmware_version": info.firmware_version,
            "connection_type": shared.meta.connection_type,
            "mode": "app",
            "vendor_id": format!("{:#x}", shared.meta.vendor_id),
            "product_id": format!("{:#x}", shared.meta.product_id),
            "server_version": shared.cfg.server_version,
        }),
        interval: DEFAULT_INTERVAL_MS,
    })
}

fn socket_for(ip: Ipv4Addr) -> std::io::Result<UdpSocket> {
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_multicast_if_v4(&ip)?;
    s.set_multicast_ttl_v4(1)?;
    s.set_multicast_loop_v4(true)?;
    s.bind(&SocketAddr::from(SocketAddrV4::new(ip, 0)).into())?;
    s.set_nonblocking(true)?;
    Ok(s.into())
}

pub async fn run(shared: Arc<Shared>) {
    let mut sockets: HashMap<Ipv4Addr, UdpSocket> = HashMap::new();
    let mut failing: HashSet<Ipv4Addr> = HashSet::new();
    let mut tick = tokio::time::interval(PERIOD);
    let target = SocketAddr::V4(shared.cfg.multicast);
    let mut announced_control = false;
    info!(group = %target, "announcer started");
    loop {
        tick.tick().await;
        let ifaces = super::netif::announce_interfaces(
            shared
                .accept_remote
                .load(std::sync::atomic::Ordering::Relaxed),
        )
        .into_iter()
        .filter(|i| {
            let only = &shared.cfg.announce_interfaces;
            i.loopback || only.is_empty() || only.iter().any(|n| *n == i.name)
        })
        .collect::<Vec<_>>();
        let live: HashSet<Ipv4Addr> = ifaces.iter().map(|i| i.addr).collect();
        sockets.retain(|ip, _| live.contains(ip));
        for iface in &ifaces {
            let ip = iface.addr;
            if !sockets.contains_key(&ip) {
                match socket_for(ip) {
                    Ok(s) => {
                        debug!(iface = %iface.name, %ip, "announce socket");
                        sockets.insert(ip, s);
                    }
                    Err(e) => {
                        if failing.insert(ip) {
                            warn!(iface = %iface.name, %ip, error = %e, "cannot announce on this interface");
                        }
                        continue;
                    }
                }
            }
            let sock = &sockets[&ip];
            let mut announces = vec![admin_announce(&shared, ip)];
            if let Some(c) = control_announce(&shared, ip) {
                if !announced_control {
                    info!(port = c.port, "announcing the device control service");
                    announced_control = true;
                }
                announces.push(c);
            }
            for a in announces {
                let body = serde_json::to_vec(&a).expect("announce serialises");
                match sock.send_to(&body, target) {
                    Ok(_) => {
                        failing.remove(&ip);
                    }
                    Err(e) => {
                        if failing.insert(ip) {
                            warn!(iface = %iface.name, %ip, error = %e, "announce send failed");
                        }
                    }
                }
            }
        }
    }
}
