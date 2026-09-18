//! Async server runtime built on tokio.
//!
//! Two long-running tasks:
//!
//! * [`announcer`]   — UDP multicast announcer. Joins
//!   `239.192.5.8:5008` and emits one [`Announce`] datagram per
//!   service per interface every 500 ms.
//! * [`listener`]    — TCP listener. Accepts connections on port 2030
//!   and 2029, framing each socket via the length-prefixed JSON
//!   codec, dispatching to a per-connection [`session::Session`]
//!   state machine.
//!
//! Neither task talks to real hardware yet — until the Thunderbolt
//! driver lands, the server returns canned state from a snapshot.
//! That's enough for the official Antelope Launcher to discover us
//! and connect; useful as a continuous test oracle.

pub mod announcer;
pub mod listener;
pub mod session;
pub mod state;

use std::net::SocketAddr;

use anyhow::Result;
use tracing::info;

use crate::protocol::discovery::{MULTICAST_GROUP, MULTICAST_PORT};

/// Top-level server config.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// IP we'll claim in announces (the local host's address on the
    /// outgoing interface). For now a single bind address is fine —
    /// future work: enumerate every interface and announce on each.
    pub bind_ip: std::net::IpAddr,

    /// Address for the admin (`_antelope_admin`) listener (typically
    /// `0.0.0.0:2029`).
    pub admin_listen: SocketAddr,

    /// Address for the control (`_antelope_control`) listener
    /// (typically `0.0.0.0:2030`).
    pub control_listen: SocketAddr,

    /// Display name for the server (admin announce `name` field).
    pub server_name: String,

    /// Display name for the device (control announce `device_name`).
    pub device_name: String,

    /// Server version reported in announces and notifications.
    pub server_version: String,

    /// Multicast group + port. Defaults to Antelope's official
    /// `239.192.5.8:5008`.
    pub multicast_addr: SocketAddr,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_ip: "0.0.0.0".parse().unwrap(),
            admin_listen: "0.0.0.0:2029".parse().unwrap(),
            control_listen: "0.0.0.0:2030".parse().unwrap(),
            server_name: "antelope-manager-server".into(),
            device_name: "Galaxy32".into(),
            server_version: env!("CARGO_PKG_VERSION").into(),
            multicast_addr: format!("{MULTICAST_GROUP}:{MULTICAST_PORT}").parse().unwrap(),
        }
    }
}

/// Run the full server. Returns when both subtasks exit (which they
/// shouldn't — this is intended to run until ctrl-C).
pub async fn run(cfg: ServerConfig) -> Result<()> {
    info!(
        admin = %cfg.admin_listen,
        control = %cfg.control_listen,
        multicast = %cfg.multicast_addr,
        "starting antelope-manager-server"
    );

    let state = std::sync::Arc::new(state::SharedState::new(&cfg));

    let announcer_task = tokio::spawn(announcer::run(cfg.clone(), state.clone()));
    let listener_task = tokio::spawn(listener::run(cfg.clone(), state.clone()));

    tokio::select! {
        r = announcer_task => match r? { Ok(()) => Ok(()), Err(e) => Err(e) },
        r = listener_task => match r? { Ok(()) => Ok(()), Err(e) => Err(e) },
    }
}
