//! TCP listener: accepts connections on the admin (2029) and control
//! (2030) ports and spawns one [`session::Session`] task per accepted
//! socket.

use std::sync::Arc;

use anyhow::{Context, Result};
use tokio::net::TcpListener;
use tracing::{info, warn};

use crate::server::{session, state::SharedState, ServerConfig};

pub async fn run(cfg: ServerConfig, state: Arc<SharedState>) -> Result<()> {
    let admin = TcpListener::bind(cfg.admin_listen)
        .await
        .with_context(|| format!("bind admin listener {}", cfg.admin_listen))?;
    let control = TcpListener::bind(cfg.control_listen)
        .await
        .with_context(|| format!("bind control listener {}", cfg.control_listen))?;

    info!(
        admin = %cfg.admin_listen,
        control = %cfg.control_listen,
        "tcp listeners up"
    );

    loop {
        tokio::select! {
            r = admin.accept() => {
                match r {
                    Ok((sock, peer)) => {
                        let state = state.clone();
                        info!(role = "admin", peer = %peer, "accepted");
                        tokio::spawn(async move {
                            if let Err(e) = session::run_admin(sock, state).await {
                                warn!(role = "admin", peer = %peer, error = %e, "session ended");
                            }
                        });
                    }
                    Err(e) => warn!(role = "admin", error = %e, "accept failed"),
                }
            }
            r = control.accept() => {
                match r {
                    Ok((sock, peer)) => {
                        let state = state.clone();
                        info!(role = "control", peer = %peer, "accepted");
                        tokio::spawn(async move {
                            if let Err(e) = session::run_control(sock, state).await {
                                warn!(role = "control", peer = %peer, error = %e, "session ended");
                            }
                        });
                    }
                    Err(e) => warn!(role = "control", error = %e, "accept failed"),
                }
            }
        }
    }
}
