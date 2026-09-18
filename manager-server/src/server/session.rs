//! Per-connection session state machine.
//!
//! Each TCP socket gets one of two session loops: [`run_admin`] for
//! port 2029 (`_antelope_admin`) and [`run_control`] for port 2030
//! (`_antelope_control`). Both share the same length-prefixed JSON
//! framing (see [`crate::protocol::framing`]); they differ only in
//! what envelopes they emit.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tracing::{debug, info, warn};

use crate::protocol::envelope::{Header, RpcCall, ServerFrame};
use crate::protocol::framing::{decode_frame, encode_frame, FrameError};
use crate::server::state::SharedState;

const READ_BUF_HINT: usize = 8 * 1024;
const CYCLIC_PUSH_HZ: u64 = 10;

/// Admin (port 2029) session. Periodically emits a `notification`
/// frame describing server status; ignores everything the client
/// sends (real Launcher doesn't write here on persistent connections,
/// per capture #2).
pub async fn run_admin(mut sock: TcpStream, state: Arc<SharedState>) -> Result<()> {
    sock.set_nodelay(true).ok();
    let mut ticker = tokio::time::interval(Duration::from_millis(2200));
    let (mut rd, mut wr) = sock.split();
    let mut read_buf = Vec::with_capacity(READ_BUF_HINT);
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                let frame = ServerFrame::Notification {
                    contents: format!(
                        "Server ver. {} running\n\nDevice: {}\n\nStatus: running\n",
                        state.server_version, state.device_name,
                    ),
                    state: "running".into(),
                };
                let body = serde_json::to_vec(&frame).context("serialize notification")?;
                wr.write_all(&encode_frame(&body)).await.context("admin write")?;
            }
            n = rd.read_buf(&mut read_buf) => {
                let n = n.context("admin read")?;
                if n == 0 { return Ok(()); }
                // Drain anything they send; we don't currently use it.
                read_buf.clear();
            }
        }
    }
}

/// Control (port 2030) session. Reads framed RPC calls (e.g.
/// `initialize_format`, `set_mixer`, `get_routing`) and pushes the
/// cyclic master-state frame at ~10 Hz.
pub async fn run_control(mut sock: TcpStream, state: Arc<SharedState>) -> Result<()> {
    sock.set_nodelay(true).ok();
    let push_period = Duration::from_millis(1000 / CYCLIC_PUSH_HZ);
    let mut ticker = tokio::time::interval(push_period);
    let (mut rd, mut wr) = sock.split();
    let mut read_buf: Vec<u8> = Vec::with_capacity(READ_BUF_HINT);
    let mut handshook = false;

    loop {
        tokio::select! {
            _ = ticker.tick(), if handshook => {
                let snapshot = state.master_state.read().await.clone();
                let seq = *state.master_seq.read().await;
                let frame = ServerFrame::Cyclic {
                    protocol_version: 1,
                    header: Header { cmd: 115, seq, ext2: 0x3FFF_FFFF, ext3: 0 },
                    contents: serde_json::to_value(&snapshot).expect("cyclic state serializable"),
                };
                let body = serde_json::to_vec(&frame).expect("serialize cyclic");
                if let Err(e) = wr.write_all(&encode_frame(&body)).await {
                    warn!(error = %e, "control write failed");
                    return Ok(());
                }
            }
            n = rd.read_buf(&mut read_buf) => {
                let n = n.context("control read")?;
                if n == 0 { return Ok(()); }
                while let Some((body, consumed)) = try_decode(&read_buf)? {
                    handle_rpc(body, &state, &mut handshook).await;
                    read_buf.drain(..consumed);
                }
            }
        }
    }
}

/// Attempt to extract one RPC frame from `buf`. `Ok(None)` means we
/// need more bytes; `Ok(Some)` returns the decoded body slice and the
/// number of bytes consumed (so the caller can `drain` them).
fn try_decode(buf: &[u8]) -> Result<Option<(Vec<u8>, usize)>> {
    match decode_frame(buf) {
        Ok((body, consumed)) => Ok(Some((body.to_vec(), consumed))),
        Err(FrameError::NeedHeader(_)) | Err(FrameError::Truncated { .. }) => Ok(None),
        Err(e) => Err(anyhow::anyhow!("frame decode: {e}")),
    }
}

async fn handle_rpc(body: Vec<u8>, state: &Arc<SharedState>, handshook: &mut bool) {
    let call: RpcCall = match serde_json::from_slice(&body) {
        Ok(c) => c,
        Err(e) => {
            debug!(error = %e, "non-RPC body — ignoring");
            return;
        }
    };
    let _ = state; // unused for now
    match call.method.as_str() {
        "initialize_format" => {
            *handshook = true;
            info!(method = "initialize_format", "handshake received");
        }
        m => {
            debug!(method = m, "rpc received (no handler)");
        }
    }
}
