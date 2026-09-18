//! Binary entry point. Starts the server with default config + env
//! filtered tracing.

use anyhow::Result;
use antelope_manager_server::server::{run, ServerConfig};

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "antelope_manager_server=info".parse().unwrap()),
        )
        .init();

    let mut cfg = ServerConfig::default();
    // Convenience: ANTELOPE_PORT_OFFSET=100 → admin 2129, control 2130.
    // Useful when the official server is already on the canonical
    // ports so we can run our reimpl alongside it for testing.
    if let Ok(off) = std::env::var("ANTELOPE_PORT_OFFSET") {
        if let Ok(off) = off.parse::<u16>() {
            cfg.admin_listen.set_port(cfg.admin_listen.port() + off);
            cfg.control_listen.set_port(cfg.control_listen.port() + off);
        }
    }
    run(cfg).await
}
