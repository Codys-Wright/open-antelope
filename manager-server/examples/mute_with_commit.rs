//! Try to mute mixer 0 inputs 1+2, but also probe the
//! `device_updated` flag and try `clear_update_flag` as a possible
//! commit step.
//!
//! Sequence:
//! 1. Read current `device_updated` from a cyclic frame.
//! 2. Send `set_mixer` mute=1 to mixer 0 ch 1+2.
//! 3. Read `device_updated` again — did it become 1?
//! 4. Send `clear_update_flag` (no args).
//! 5. Read `device_updated` — did it return to 0?
//! 6. Pause so the user can check the UI for mute indicators.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use antelope_manager_server::protocol::framing::{decode_frame, encode_frame, FrameError};

#[tokio::main]
async fn main() -> Result<()> {
    let mut sock = TcpStream::connect("127.0.0.1:2030").await.context("connect")?;
    sock.set_nodelay(true)?;
    let init = std::fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("notes/samples/client_initialize_format.json"),
    )?;
    sock.write_all(&encode_frame(&init)).await?;
    eprintln!("→ initialize_format");

    let du0 = read_field(&mut sock, "device_updated").await?;
    eprintln!("device_updated before any write: {du0}");

    eprintln!("→ set_mixer mute=1 on mixer 0 ch 1+2");
    for (ch, sender, pan) in [(1u8, 1u8, 2u8), (2u8, 2u8, 62u8)] {
        let body = format!(
            r#"["set_mixer", [0, {ch}], {{"sender": {sender}, "level": 3, "pan": {pan}, "mute": 1, "solo": 0, "send": 96}}]"#
        );
        sock.write_all(&encode_frame(body.as_bytes())).await?;
    }

    let du1 = read_field(&mut sock, "device_updated").await?;
    eprintln!("device_updated after set_mixer: {du1}");

    eprintln!("→ clear_update_flag");
    sock.write_all(&encode_frame(br#"["clear_update_flag", [], {}]"#)).await?;

    let du2 = read_field(&mut sock, "device_updated").await?;
    eprintln!("device_updated after clear_update_flag: {du2}");

    eprintln!();
    eprintln!("==> WATCH UI for ~10 s to see if mute lights on now ...");
    tokio::time::sleep(Duration::from_secs(10)).await;

    eprintln!();
    eprintln!("→ unmute (cleanup)");
    for (ch, sender, pan) in [(1u8, 1u8, 2u8), (2u8, 2u8, 62u8)] {
        let body = format!(
            r#"["set_mixer", [0, {ch}], {{"sender": {sender}, "level": 3, "pan": {pan}, "mute": 0, "solo": 0, "send": 96}}]"#
        );
        sock.write_all(&encode_frame(body.as_bytes())).await?;
    }
    sock.write_all(&encode_frame(br#"["clear_update_flag", [], {}]"#)).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    eprintln!("done.");
    Ok(())
}

async fn read_field(sock: &mut TcpStream, key: &str) -> Result<u64> {
    let mut buf = vec![0u8; 65536];
    let mut accum = Vec::new();
    let started = std::time::Instant::now();
    while started.elapsed() < Duration::from_secs(2) {
        let n = tokio::time::timeout(Duration::from_millis(500), sock.read(&mut buf))
            .await
            .map_err(|_| anyhow::anyhow!("timeout"))??;
        if n == 0 {
            anyhow::bail!("server closed");
        }
        accum.extend_from_slice(&buf[..n]);
        let mut cursor = 0;
        while cursor + 4 <= accum.len() {
            match decode_frame(&accum[cursor..]) {
                Ok((body, consumed)) => {
                    if let Ok(v) = serde_json::from_slice::<Value>(body) {
                        if let Some(val) = v
                            .get("contents")
                            .and_then(|c| c.get(key))
                            .and_then(|n| n.as_u64())
                        {
                            return Ok(val);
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
    anyhow::bail!("no cyclic frame with field `{key}` within 2s")
}
