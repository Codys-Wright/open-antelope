//! The real Galaxy 32 through `/dev/galaxyN` (`snd_galaxy`).
//!
//! The node carries whole code-10 control messages: `write()` takes one
//! `PCIe`-wrapped report, `read()` returns one received message per call;
//! `O_NONBLOCK` + `poll()` are supported and only one opener is allowed
//! (see open-antelope `driver/README.md`).

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use tokio::io::unix::AsyncFd;
use tokio::sync::mpsc;
use tracing::{debug, error, info, warn};

use super::{read_only_allows, DeviceBackend, DeviceLink};
use crate::codec::{pcie, Header};

pub struct GalaxyBackend {
    pub path: PathBuf,
    pub read_only: bool,
}

impl GalaxyBackend {
    pub fn new(path: impl Into<PathBuf>, read_only: bool) -> Self {
        Self {
            path: path.into(),
            read_only,
        }
    }
}

impl DeviceBackend for GalaxyBackend {
    fn describe(&self) -> String {
        format!(
            "{} (snd_galaxy){}",
            self.path.display(),
            if self.read_only { ", read-only" } else { "" }
        )
    }

    fn start(self: Box<Self>) -> io::Result<DeviceLink> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&self.path)
            .map_err(|e| io::Error::new(e.kind(), format!("open {}: {e}", self.path.display())))?;
        let fd = AsyncFd::new(file)?;
        info!(path = %self.path.display(), read_only = self.read_only, "device node open");
        let (to_device, out_rx) = mpsc::channel::<Vec<u8>>(64);
        let (in_tx, from_device) = mpsc::channel::<Vec<u8>>(1024);
        tokio::spawn(run(fd, out_rx, in_tx, self.read_only, self.path.clone()));
        Ok(DeviceLink {
            to_device,
            from_device,
        })
    }
}

async fn run(
    fd: AsyncFd<File>,
    mut out_rx: mpsc::Receiver<Vec<u8>>,
    in_tx: mpsc::Sender<Vec<u8>>,
    read_only: bool,
    path: PathBuf,
) {
    let mut buf = vec![0u8; pcie::MAX_MESSAGE];
    loop {
        tokio::select! {
            out = out_rx.recv() => {
                let Some(report) = out else { break };
                if read_only && !read_only_allows(&report) {
                    error!(header = ?Header::parse(&report), "read-only: backend refused a non-get report");
                    continue;
                }
                if crate::guard::is_known_wedge(&report) {
                    error!(header = ?Header::parse(&report), "backend refused a known-wedge get");
                    continue;
                }
                if let Err(e) = write_message(&fd, &pcie::wrap(&report)).await {
                    error!(error = %e, "device write failed");
                    if e.raw_os_error() == Some(libc::ENODEV) { break; }
                }
            }
            ready = fd.readable() => {
                let mut guard = match ready {
                    Ok(g) => g,
                    Err(e) => { error!(error = %e, "device poll failed"); break; }
                };
                match guard.try_io(|inner| inner.get_ref().read(&mut buf)) {
                    Err(_would_block) => continue,
                    Ok(Ok(0)) => { warn!("device node returned EOF (device removed?)"); break; }
                    Ok(Ok(n)) => {
                        match pcie::unwrap(&buf[..n]) {
                            Some((pcie::CODE_CPANEL, _status, report)) => {
                                if in_tx.send(report.to_vec()).await.is_err() { break; }
                            }
                            Some((code, status, _)) => debug!(code, status, "ignoring non-code-10 message"),
                            None => warn!(len = n, "malformed message from the device node"),
                        }
                    }
                    Ok(Err(e)) => { error!(error = %e, "device read failed"); break; }
                }
            }
        }
    }
    info!(path = %path.display(), "device link closed");
}

async fn write_message(fd: &AsyncFd<File>, msg: &[u8]) -> io::Result<()> {
    loop {
        let mut guard = fd.writable().await?;
        match guard.try_io(|inner| inner.get_ref().write(msg)) {
            Ok(Ok(n)) if n == msg.len() => return Ok(()),
            Ok(Ok(n)) => return Err(io::Error::other(format!("short write {n}/{}", msg.len()))),
            Ok(Err(e)) => return Err(e),
            Err(_would_block) => continue,
        }
    }
}
