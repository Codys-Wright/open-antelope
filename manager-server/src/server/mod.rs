//! The network side: admin and control TCP services and the multicast
//! announcer (notes/2026-12-14_manager-server-architecture.md §4).
//!
//! - admin (`_antelope_admin._tcp`): first free port from 2020; status
//!   notification every 0.5 s, a handful of admin commands;
//! - control (`_antelope_control._tcp`, one per device): next free port;
//!   started after the device handshake; JSON `[command, args, kwargs]`
//!   requests, `single` replies, `notification` relays, the merged `cyclic`
//!   stream;
//! - beacon: one JSON announce per service per interface on
//!   239.192.5.8:5008 every 1/3 s.
//!
//! Framing on both TCP services: `[u32 BE length incl. itself][UTF-8 JSON]`.

pub mod admin;
pub mod announcer;
pub mod control;
pub mod hub;
pub mod netif;

use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use tracing::{info, warn};
use uuid::Uuid;

use crate::engine::{Engine, RequestError};
use crate::protocol::discovery::{MULTICAST_GROUP, MULTICAST_PORT};
use crate::protocol::framing::{decode_frame, encode_frame, FrameError};
use hub::{Hub, Service};

/// Antelope's port range (`PortRangeManager(2020, 2052)`).
pub const PORT_RANGE_END: u16 = 2052;

#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Accept clients from other hosts (Antelope's
    /// `accept_remote_connections`). Default on.
    pub accept_remote: bool,
    /// First admin port to try (Antelope: 2020). 0 = any free port.
    pub admin_port: u16,
    /// First control port to try (Antelope: the next free one, 2021+).
    /// 0 = any free port.
    pub control_port: u16,
    /// Listening address.
    pub bind: IpAddr,
    /// Send multicast announces.
    pub announce: bool,
    /// Interfaces to announce on (by name); empty = every multicast
    /// interface. Loopback is always included.
    pub announce_interfaces: Vec<String>,
    pub multicast: SocketAddrV4,
    /// `server_version` we announce. Antelope's clients compare it with
    /// their own; 1.8.20 is the release the decoded protocol comes from.
    pub server_version: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            accept_remote: true,
            admin_port: 2020,
            control_port: 2021,
            bind: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            announce: true,
            announce_interfaces: Vec::new(),
            multicast: SocketAddrV4::new(MULTICAST_GROUP.parse().unwrap(), MULTICAST_PORT),
            server_version: "1.8.20".into(),
        }
    }
}

/// What the backend tells clients about itself.
#[derive(Debug, Clone)]
pub struct BackendMeta {
    pub describe: String,
    pub connection_type: String,
    pub vendor_id: u16,
    pub product_id: u16,
}

pub struct Shared {
    pub cfg: ServerConfig,
    pub engine: Arc<Engine>,
    pub meta: BackendMeta,
    pub hub: Hub,
    pub accept_remote: AtomicBool,
    pub admin_uuid: Uuid,
    pub control_uuid: Uuid,
    pub admin_port: u16,
    control_port: watch::Sender<Option<u16>>,
}

impl Shared {
    pub fn control_port(&self) -> Option<u16> {
        *self.control_port.borrow()
    }

    pub fn accepts(&self, peer: IpAddr) -> bool {
        self.accept_remote.load(Ordering::Relaxed) || netif::is_local(peer)
    }

    /// Apply `accept_remote_connections` live (drops remote clients when
    /// turned off).
    pub fn set_accept_remote(&self, on: bool) {
        self.accept_remote.store(on, Ordering::Relaxed);
        if !on {
            self.hub.retain(|p| netif::is_local(p.ip()));
        }
        info!(accept_remote = on, "remote connections policy changed");
    }
}

pub struct ServerHandle {
    pub shared: Arc<Shared>,
    tasks: Vec<JoinHandle<()>>,
}

impl ServerHandle {
    pub fn admin_addr(&self) -> SocketAddr {
        SocketAddr::new(local_ip(self.shared.cfg.bind), self.shared.admin_port)
    }

    /// Waits for the device handshake and the control listener.
    pub async fn control_addr(&self) -> SocketAddr {
        let mut rx = self.shared.control_port.subscribe();
        let port = *rx.wait_for(Option::is_some).await.expect("server alive");
        SocketAddr::new(local_ip(self.shared.cfg.bind), port.unwrap())
    }

    pub fn shutdown(self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

fn local_ip(bind: IpAddr) -> IpAddr {
    if bind.is_unspecified() {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        bind
    }
}

/// Bind the first free port from `start` (Antelope test-binds upward to the
/// end of its range). `start == 0` binds any free port.
async fn bind_from(bind: IpAddr, start: u16, skip: &[u16]) -> Result<TcpListener> {
    if start == 0 {
        return TcpListener::bind((bind, 0))
            .await
            .context("bind an ephemeral port");
    }
    for port in start..=PORT_RANGE_END.max(start) {
        if skip.contains(&port) {
            continue;
        }
        match TcpListener::bind((bind, port)).await {
            Ok(l) => return Ok(l),
            Err(e) => tracing::debug!(port, error = %e, "port busy"),
        }
    }
    anyhow::bail!("no free port in {start}..={PORT_RANGE_END}")
}

/// Start every service. The control service comes up once the device
/// handshake succeeds.
pub async fn start(
    cfg: ServerConfig,
    engine: Arc<Engine>,
    meta: BackendMeta,
) -> Result<ServerHandle> {
    let admin = bind_from(cfg.bind, cfg.admin_port, &[]).await?;
    let admin_port = admin.local_addr()?.port();
    let (control_port, _) = watch::channel(None);
    let shared = Arc::new(Shared {
        accept_remote: AtomicBool::new(cfg.accept_remote),
        cfg,
        engine,
        meta,
        hub: Hub::default(),
        admin_uuid: Uuid::new_v4(),
        control_uuid: Uuid::new_v4(),
        admin_port,
        control_port,
    });
    info!(
        port = admin_port,
        accept_remote = shared.cfg.accept_remote,
        "admin service listening"
    );
    let mut tasks = vec![
        tokio::spawn(accept_loop(Arc::clone(&shared), admin, Service::Admin)),
        tokio::spawn(admin::heartbeat(Arc::clone(&shared))),
        tokio::spawn(device_bringup(Arc::clone(&shared))),
    ];
    if shared.cfg.announce {
        tasks.push(tokio::spawn(announcer::run(Arc::clone(&shared))));
    }
    Ok(ServerHandle { shared, tasks })
}

async fn device_bringup(shared: Arc<Shared>) {
    loop {
        match shared.engine.handshake().await {
            Ok(_) => break,
            Err(RequestError::DeviceGone) => return,
            Err(e) => {
                warn!(error = %e, "device handshake failed; retrying in 5 s");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }
    let control = match bind_from(
        shared.cfg.bind,
        shared.cfg.control_port,
        &[shared.admin_port],
    )
    .await
    {
        Ok(l) => l,
        Err(e) => {
            tracing::error!(error = %e, "cannot bind the control service");
            return;
        }
    };
    let port = control.local_addr().map(|a| a.port()).unwrap_or(0);
    info!(port, "control service listening");
    shared.control_port.send_replace(Some(port));
    accept_loop(shared, control, Service::Control).await;
}

async fn accept_loop(shared: Arc<Shared>, listener: TcpListener, service: Service) {
    loop {
        match listener.accept().await {
            Ok((sock, peer)) => {
                let shared = Arc::clone(&shared);
                tokio::spawn(async move { serve_client(shared, sock, peer, service).await });
            }
            Err(e) => {
                warn!(?service, error = %e, "accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

async fn next_event(rx: &mut Option<broadcast::Receiver<Arc<str>>>) -> Option<Arc<str>> {
    let Some(r) = rx else {
        return std::future::pending().await;
    };
    loop {
        match r.recv().await {
            Ok(m) => return Some(m),
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return None,
        }
    }
}

async fn serve_client(shared: Arc<Shared>, sock: TcpStream, peer: SocketAddr, service: Service) {
    sock.set_nodelay(true).ok();
    let (mut rd, mut wr) = sock.into_split();
    if !shared.accepts(peer.ip()) {
        info!(%peer, ?service, "rejecting a remote client (remote connections are off)");
        if service == Service::Control {
            let _ = wr
                .write_all(&encode_frame(control::rejection().as_bytes()))
                .await;
        }
        return;
    }
    info!(%peer, ?service, "client connected");
    let (id, mut rx) = shared.hub.add(peer, service);
    let mut events = (service == Service::Control).then(|| shared.engine.subscribe());
    let mut writer = tokio::spawn(async move {
        loop {
            let msg = tokio::select! {
                m = rx.recv() => match m { Some(m) => m, None => break },
                m = next_event(&mut events) => match m { Some(m) => m, None => break },
            };
            if wr.write_all(&encode_frame(msg.as_bytes())).await.is_err() {
                break;
            }
        }
    });
    let mut buf: Vec<u8> = Vec::with_capacity(64 * 1024);
    'conn: loop {
        tokio::select! {
            n = rd.read_buf(&mut buf) => {
                match n {
                    Ok(0) | Err(_) => break 'conn,
                    Ok(_) => {}
                }
                loop {
                    let (body, used) = match decode_frame(&buf) {
                        Ok((b, used)) => (b.to_vec(), used),
                        Err(FrameError::NeedHeader(_)) | Err(FrameError::Truncated { .. }) => break,
                        Err(e) => { warn!(%peer, error = %e, "framing lost; closing"); break 'conn; }
                    };
                    buf.drain(..used);
                    match service {
                        Service::Control => control::handle(&shared, id, peer, &body).await,
                        Service::Admin => admin::handle(&shared, id, peer, &body).await,
                    }
                }
            }
            _ = &mut writer => break 'conn,
        }
    }
    shared.hub.remove(id);
    writer.abort();
    info!(%peer, ?service, "client disconnected");
}
