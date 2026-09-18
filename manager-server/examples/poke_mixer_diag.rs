//! Diagnostic mixer poke. Tries several hypotheses about how
//! `set_mixer` is addressed and reports whether the connection
//! stayed alive after each.
//!
//! 1. Confirm baseline: send `set_brightness(50)` → cyclic should
//!    echo it within 1s. If yes, our pipe is good.
//! 2. Replay the **exact bytes** of a captured `set_mixer` call from
//!    capture #4 (channel 1, sender 1, level 7). If THAT works in
//!    the UI, our reimpl has a serialization bug. If it doesn't,
//!    the server is rejecting `set_mixer` from us specifically.
//! 3. Try channel 0 (in case channels are 0-indexed).
//! 4. Try mixer_id 1 instead of 0.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use antelope_manager_server::protocol::framing::{decode_frame, encode_frame, FrameError};

const SERVER: &str = "127.0.0.1:2030";

/// One verbatim set_mixer call captured during capture #4 (mute ON,
/// stereo strip, sender 1). Re-emitted byte-for-byte.
const VERBATIM_SET_MIXER_LAUNCHER: &str =
    r#"["set_mixer", [0, 1], {"sender": 1, "level": 7, "pan": 2, "mute": 0, "solo": 0, "send": 96}]"#;

#[tokio::main]
async fn main() -> Result<()> {
    let mut sock = TcpStream::connect(SERVER).await.context("connect")?;
    sock.set_nodelay(true)?;

    // Handshake.
    let init_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("notes/samples/client_initialize_format.json");
    let init_bytes = std::fs::read(&init_path)?;
    sock.write_all(&encode_frame(&init_bytes)).await?;
    eprintln!("→ initialize_format ({} bytes)", init_bytes.len());

    let baseline = read_until_brightness(&mut sock).await?;
    eprintln!("baseline cyclic brightness = {}", baseline);

    // 1. Confirm baseline write path.
    eprintln!();
    eprintln!("=== test 1: set_brightness(50) (sanity) ===");
    write_call(&mut sock, br#"["set_brightness", [50], {}]"#).await?;
    let after_b = wait_brightness(&mut sock, 50, Duration::from_secs(2)).await;
    eprintln!("  result: {after_b:?}");

    // 2. Verbatim Launcher set_mixer.
    eprintln!();
    eprintln!("=== test 2: verbatim Launcher set_mixer (mixer 0 ch 1) ===");
    eprintln!("  body: {}", VERBATIM_SET_MIXER_LAUNCHER);
    write_call(&mut sock, VERBATIM_SET_MIXER_LAUNCHER.as_bytes()).await?;
    drain_briefly(&mut sock, Duration::from_millis(800)).await;
    eprintln!("  → check Mixer 1 UI: did channel 1 level move to 7?");

    // 3. Channel 0 hypothesis.
    eprintln!();
    eprintln!("=== test 3: set_mixer(0, 0) — channel 0 hypothesis ===");
    write_call(&mut sock,
        br#"["set_mixer", [0, 0], {"sender": 0, "level": 25, "pan": 32, "mute": 0, "solo": 0, "send": 96}]"#).await?;
    drain_briefly(&mut sock, Duration::from_millis(400)).await;

    // 4. Mixer id 1 hypothesis.
    eprintln!();
    eprintln!("=== test 4: set_mixer(1, 1) — mixer_id 1 (UI 'Mixer 2'?) ===");
    write_call(&mut sock,
        br#"["set_mixer", [1, 1], {"sender": 1, "level": 25, "pan": 2, "mute": 0, "solo": 0, "send": 96}]"#).await?;
    drain_briefly(&mut sock, Duration::from_millis(400)).await;

    // 5. Restore brightness and finish.
    eprintln!();
    eprintln!("=== restoring brightness ===");
    write_call(
        &mut sock,
        format!(r#"["set_brightness", [{baseline}], {{}}]"#).as_bytes(),
    )
    .await?;
    let restored = wait_brightness(&mut sock, baseline, Duration::from_secs(2)).await;
    eprintln!("  brightness restored: {restored:?}");
    Ok(())
}

async fn write_call(sock: &mut TcpStream, body: &[u8]) -> Result<()> {
    sock.write_all(&encode_frame(body)).await?;
    Ok(())
}

async fn drain_briefly(sock: &mut TcpStream, dur: Duration) {
    let mut buf = [0u8; 65536];
    let _ = tokio::time::timeout(dur, sock.read(&mut buf)).await;
}

async fn wait_brightness(sock: &mut TcpStream, target: u8, dur: Duration) -> Option<u8> {
    let mut buf = vec![0u8; 65536];
    let mut accum = Vec::new();
    let started = std::time::Instant::now();
    while started.elapsed() < dur {
        if let Ok(Ok(n)) =
            tokio::time::timeout(Duration::from_millis(300), sock.read(&mut buf)).await
        {
            if n == 0 {
                break;
            }
            accum.extend_from_slice(&buf[..n]);
        }
        let mut cursor = 0;
        while cursor + 4 <= accum.len() {
            match decode_frame(&accum[cursor..]) {
                Ok((body, consumed)) => {
                    if let Ok(v) = serde_json::from_slice::<Value>(body) {
                        if let Some(b) = v
                            .get("contents")
                            .and_then(|c| c.get("brightness"))
                            .and_then(|n| n.as_u64())
                        {
                            if b as u8 == target {
                                return Some(b as u8);
                            }
                        }
                    }
                    cursor += consumed;
                }
                Err(FrameError::NeedHeader(_)) | Err(FrameError::Truncated { .. }) => break,
                Err(_) => break,
            }
        }
        accum.drain(..cursor);
    }
    None
}

async fn read_until_brightness(sock: &mut TcpStream) -> Result<u8> {
    let mut buf = vec![0u8; 65536];
    let mut accum = Vec::new();
    let started = std::time::Instant::now();
    loop {
        if started.elapsed() > Duration::from_secs(3) {
            anyhow::bail!("timeout waiting for cyclic")
        }
        let n = tokio::time::timeout(Duration::from_millis(800), sock.read(&mut buf))
            .await??;
        if n == 0 {
            anyhow::bail!("server closed")
        }
        accum.extend_from_slice(&buf[..n]);
        let mut cursor = 0;
        while cursor + 4 <= accum.len() {
            if let Ok((body, consumed)) = decode_frame(&accum[cursor..]) {
                if let Ok(v) = serde_json::from_slice::<Value>(body) {
                    if let Some(b) = v
                        .get("contents")
                        .and_then(|c| c.get("brightness"))
                        .and_then(|n| n.as_u64())
                    {
                        return Ok(b as u8);
                    }
                }
                cursor += consumed;
            } else {
                break;
            }
        }
        accum.drain(..cursor);
    }
}
