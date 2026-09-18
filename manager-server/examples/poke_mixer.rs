//! Live test: connect to the running official Antelope Manager
//! Server and ramp the volume on mixer 0, channels 1 and 2.
//!
//! Run with `cargo run -p antelope-manager-server --example poke_mixer`.
//! Watch the UI's Mixer 1 strip for the first two channels — their
//! `level` knob should sweep up and back down over ~6 seconds.
//!
//! ## What this proves
//!
//! That our typed wire layer is interoperable with the real server:
//! framing, JSON envelope, RPC array shape, and the handshake. We
//! don't manage state here — we just dial in and write.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use antelope_manager_server::protocol::envelope::{ClientCall, RpcCall};
use antelope_manager_server::protocol::framing::{decode_frame, encode_frame, FrameError};
use antelope_manager_server::protocol::rpc::set_mixer::{Args as MixArgs, Kwargs as MixKwargs};
use antelope_manager_server::protocol::rpc::SetMixer;

const SERVER: &str = "127.0.0.1:2030";

/// Cosmetic kwargs that match what we observed Antelope's own clients
/// sending (capture #4 / #5). Only `level` matters for this demo —
/// the others must be present because `set_mixer` is full-state
/// replacement.
fn mixer_kwargs(sender: u8, level: u8) -> MixKwargs {
    MixKwargs {
        sender,
        level,
        pan: if sender == 1 { 2 } else { 62 },
        mute: false,
        solo: false,
        send: 96,
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut sock = TcpStream::connect(SERVER)
        .await
        .with_context(|| format!("connect {SERVER}"))?;
    sock.set_nodelay(true)?;

    // ---- 1. Handshake: replay a captured initialize_format payload. ----
    let init_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("notes/samples/client_initialize_format.json");
    let init_bytes = std::fs::read(&init_path)
        .with_context(|| format!("read {}", init_path.display()))?;
    eprintln!("→ initialize_format ({} bytes)", init_bytes.len());
    sock.write_all(&encode_frame(&init_bytes)).await?;

    // Drain whatever the server sends back for ~250ms so the handshake
    // settles before we issue writes.
    tokio::time::sleep(Duration::from_millis(250)).await;
    let mut buf = vec![0u8; 64 * 1024];
    let _ = tokio::time::timeout(Duration::from_millis(50), sock.read(&mut buf)).await;

    // ---- 2. Ramp the volume on mixer 0, channels 1 and 2. ----
    eprintln!("→ ramp mixer 0, channels 1+2: level 0 → 30 → 0 (sweep up + back)");
    let levels: Vec<u8> = (0u8..=30)
        .step_by(2)
        .chain((0u8..=30).step_by(2).rev())
        .collect();

    for (i, &level) in levels.iter().enumerate() {
        for channel in 1u8..=2u8 {
            // Stereo strips have two senders; emit both for visual coverage.
            for sender in 1u8..=2u8 {
                let call = ClientCall::<SetMixer>::new(
                    MixArgs::new(0, channel),
                    mixer_kwargs(sender, level),
                );
                let body = serde_json::to_vec(&call)?;
                sock.write_all(&encode_frame(&body)).await?;
            }
        }
        if i % 4 == 0 {
            eprintln!("  step {:2}/{:2}: level={}", i + 1, levels.len(), level);
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }

    // ---- 3. Read whatever the server pushed back for a moment, then exit. ----
    let mut got = 0usize;
    let mut accum = Vec::with_capacity(8192);
    let drain = tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            let n = sock.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            accum.extend_from_slice(&buf[..n]);
            got += n;
        }
        Ok::<_, std::io::Error>(())
    })
    .await;
    let _ = drain;

    let mut frames = 0usize;
    let mut cursor = 0usize;
    while cursor + 4 <= accum.len() {
        match decode_frame(&accum[cursor..]) {
            Ok((body, consumed)) => {
                frames += 1;
                cursor += consumed;
                if frames <= 1 {
                    if let Ok(call) = serde_json::from_slice::<RpcCall>(body) {
                        eprintln!("← server array frame: method={:?}", call.method);
                    } else if let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) {
                        let kind = v.get("type").and_then(|t| t.as_str()).unwrap_or("?");
                        let cmd = v
                            .get("header")
                            .and_then(|h| h.get("cmd"))
                            .and_then(|c| c.as_u64());
                        eprintln!("← server object frame: type={:?} cmd={:?}", kind, cmd);
                    }
                }
            }
            Err(FrameError::NeedHeader(_)) | Err(FrameError::Truncated { .. }) => break,
            Err(e) => {
                eprintln!("frame decode error: {e}");
                break;
            }
        }
    }
    eprintln!("← drained {} bytes / {} frames from server", got, frames);

    eprintln!("done.");
    Ok(())
}
