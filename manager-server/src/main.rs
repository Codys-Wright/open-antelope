//! `antelope-manager-server`: a Linux Manager Server for the Galaxy 32.
//!
//! ```text
//! antelope-manager-server --device /dev/galaxy0 [--allow-writes] [--accept-remote | --local-only]
//! antelope-manager-server --fake [--allow-writes]     # simulated Galaxy 32, no hardware
//! ```

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use antelope_manager_server::backend::fake::FakeBackend;
use antelope_manager_server::backend::galaxy::GalaxyBackend;
use antelope_manager_server::backend::DeviceBackend;
use antelope_manager_server::engine::{Engine, EngineConfig};
use antelope_manager_server::guard::{Guard, GuardConfig};
use antelope_manager_server::server::{self, BackendMeta, ServerConfig};
use anyhow::{bail, Context, Result};
use tracing::{error, info, warn};

const USAGE: &str = "\
usage: antelope-manager-server (--device PATH | --fake) [options]

  --device PATH         the Galaxy control node (snd_galaxy), e.g. /dev/galaxy0
  --fake                a simulated Galaxy 32 instead of hardware
  --allow-writes        forward set_* and other device-mutating requests.
                        Default is READ-ONLY: only 0x74 get_* reads reach
                        the device (--read-only is accepted, a no-op)
  --deny-get E2:E3      never forward the 0x74 get with ext2 E2 / ext3 E3;
                        answer it locally with zeros (repeatable). 11:0 is
                        always denied (wedges the report engine)
  --selector-log PATH   append every client request (name, header, verdict)
                        as JSON lines
  --trip-after N        stop forwarding after N consecutive reply timeouts
                        (default 2; 0 = never)
  --accept-remote       accept clients from other hosts (default)
  --local-only          accept only clients on this host; announce on loopback only
  --admin-port N        first admin port to try (default 2020)
  --control-port N      first control port to try (default 2021)
  --no-announce         do not send multicast announces
  --announce-on IFACE   announce only on this interface (repeatable; loopback always)
  --server-version V    server_version to announce (default 1.8.20)
  --request-timeout-ms N  device reply timeout (default 3000)

Logging: RUST_LOG (default antelope_manager_server=info).";

struct Args {
    device: Option<PathBuf>,
    fake: bool,
    read_only: bool,
    guard: GuardConfig,
    selector_log: Option<PathBuf>,
    server: ServerConfig,
    timeout: Duration,
}

fn parse_args() -> Result<Args> {
    let mut a = Args {
        device: None,
        fake: false,
        read_only: true,
        guard: GuardConfig::default(),
        selector_log: None,
        server: ServerConfig::default(),
        timeout: Duration::from_secs(3),
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut val = |name: &str| it.next().with_context(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--device" => a.device = Some(val("--device")?.into()),
            "--fake" => a.fake = true,
            "--read-only" => a.read_only = true,
            "--allow-writes" => a.read_only = false,
            "--deny-get" => {
                let v = val("--deny-get")?;
                let (e2, e3) = v
                    .split_once(':')
                    .with_context(|| format!("--deny-get wants EXT2:EXT3, got `{v}`"))?;
                a.guard.deny_gets.push((e2.parse()?, e3.parse()?));
            }
            "--selector-log" => a.selector_log = Some(val("--selector-log")?.into()),
            "--trip-after" => a.guard.trip_after = val("--trip-after")?.parse()?,
            "--accept-remote" => a.server.accept_remote = true,
            "--local-only" => a.server.accept_remote = false,
            "--admin-port" => a.server.admin_port = val("--admin-port")?.parse()?,
            "--control-port" => a.server.control_port = val("--control-port")?.parse()?,
            "--no-announce" => a.server.announce = false,
            "--announce-on" => a.server.announce_interfaces.push(val("--announce-on")?),
            "--server-version" => a.server.server_version = val("--server-version")?,
            "--request-timeout-ms" => {
                a.timeout = Duration::from_millis(val("--request-timeout-ms")?.parse()?)
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => bail!("unknown argument `{other}`\n\n{USAGE}"),
        }
    }
    if a.device.is_some() == a.fake {
        bail!("give exactly one of --device PATH or --fake\n\n{USAGE}");
    }
    Ok(a)
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "antelope_manager_server=info".parse().unwrap()),
        )
        .init();
    let args = parse_args()?;

    let backend: Box<dyn DeviceBackend> = match &args.device {
        Some(path) => Box::new(GalaxyBackend::new(path, args.read_only)),
        None => Box::new(FakeBackend::galaxy32().read_only(args.read_only)),
    };
    let (vendor_id, product_id) = backend.ids();
    let meta = BackendMeta {
        describe: backend.describe(),
        connection_type: backend.connection_type().into(),
        vendor_id,
        product_id,
    };
    info!(device = %meta.describe, read_only = args.read_only, accept_remote = args.server.accept_remote, "starting");
    if !args.read_only {
        warn!("writes are ENABLED: client set_* requests reach the device");
    }
    let guard = Arc::new(Guard::new(args.guard.clone(), args.selector_log.as_deref())?);
    info!(deny_gets = ?args.guard.deny_gets, trip_after = args.guard.trip_after, selector_log = ?args.selector_log, "guard");
    let link = backend.start()?;
    let engine = Engine::start(
        link,
        EngineConfig {
            read_only: args.read_only,
            request_timeout: args.timeout,
            guard: Some(Arc::clone(&guard)),
            ..EngineConfig::default()
        },
    );
    let handle = server::start(args.server, engine.clone(), meta).await?;
    info!(admin = %handle.admin_addr(), "admin service up; waiting for the device handshake");

    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        _ = tokio::signal::ctrl_c() => info!("interrupted; stopping"),
        _ = term.recv() => info!("terminated; stopping"),
        _ = engine.closed() => {
            error!("device link closed; stopping");
            handle.shutdown();
            std::process::exit(1);
        }
    }
    handle.shutdown();
    for (name, id, e2, e3, verdict, n) in guard.summary() {
        info!("selector {name} {id:#x} ext2={e2} ext3={e3} {verdict} x{n}");
    }
    Ok(())
}
