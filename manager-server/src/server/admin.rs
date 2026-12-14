//! Admin service: Antelope's `AdminServer` (status broadcast + commands).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tracing::{info, warn};

use super::control::parse_call;
use super::hub::Service;
use super::{netif, Shared};

fn result(v: bool) -> Arc<str> {
    json!({"type": "result", "contents": v}).to_string().into()
}

/// The status text Antelope's Launcher shows (format of the 1.8.x server).
pub fn description(shared: &Shared) -> String {
    let ips: Vec<String> = netif::announce_interfaces(true)
        .iter()
        .filter(|i| !i.loopback)
        .map(|i| i.addr.to_string())
        .collect();
    let mut s = format!(
        "Server ver. {} running on {} port {}\n\n",
        shared.cfg.server_version,
        if ips.is_empty() {
            "127.0.0.1".to_owned()
        } else {
            ips.join(", ")
        },
        shared.admin_port
    );
    s += if shared
        .accept_remote
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        "Accepts remote connections to devices.\n\n"
    } else {
        "Rejects remote connections to devices.\n\n"
    };
    s += "Plugged devices:\n";
    if let Some(info) = shared.engine.device_info() {
        s += &format!("{} with SN:{}\n", info.device_name, info.serial_number);
    }
    s += "\nConnected clients:\n";
    for p in shared.hub.peers(Service::Control) {
        s += &format!("{}\n", p.ip());
    }
    s += &format!(
        "\n\nStatus: running\nLinux Manager Server, device {}\n",
        shared.meta.describe
    );
    s
}

/// Every 0.5 s: `{"type":"notification","contents":<text>,"state":"running"}`
/// to every admin client.
pub async fn heartbeat(shared: Arc<Shared>) {
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    loop {
        tick.tick().await;
        if shared.hub.peers(Service::Admin).is_empty() {
            continue;
        }
        let msg =
            json!({"type": "notification", "contents": description(&shared), "state": "running"});
        shared
            .hub
            .broadcast(Service::Admin, None, msg.to_string().into());
    }
}

pub async fn handle(shared: &Arc<Shared>, id: u64, peer: SocketAddr, body: &[u8]) {
    let Some((cmd, args, _kwargs)) = parse_call(body) else {
        return;
    };
    info!(%peer, cmd, ?args, "admin command");
    match cmd.as_str() {
        "get_accept_remote_connections" => {
            let v = shared
                .accept_remote
                .load(std::sync::atomic::Ordering::Relaxed);
            shared.hub.send_to(id, result(v)).await;
        }
        "set_accept_remote_connections" => {
            if !netif::is_local(peer.ip()) {
                warn!(%peer, "set_accept_remote_connections from a remote client ignored");
                return;
            }
            shared.set_accept_remote(
                args.first().and_then(|v| v.as_i64()) == Some(1)
                    || args.first().and_then(|v| v.as_bool()) == Some(true),
            );
        }
        // Not a launchd/Windows service: no autostart, never stops on request.
        "get_autostart" => shared.hub.send_to(id, result(false)).await,
        "stop_if_unused" => shared.hub.send_to(id, result(false)).await,
        "set_autostart" | "update" | "restart" => {
            info!(cmd, "admin command has no effect on this server")
        }
        other => warn!(cmd = other, "unknown admin command"),
    }
}
