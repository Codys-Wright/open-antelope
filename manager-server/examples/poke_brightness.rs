//! Live test: write `set_brightness` against the running official
//! server and confirm the cyclic state echoes the change.
//!
//! This is the cleanest possible end-to-end test of "are our writes
//! getting through?" because `brightness` is one of the 78 fields in
//! the cmd-115 cyclic device state — so we can both write and read it
//! on the same socket. If we send `set_brightness 50` and the next
//! cyclic frame still says `brightness: 100`, the server is silently
//! dropping our writes (likely an auth / handshake issue).
//!
//! Run: `cargo run -p antelope-manager-server --example poke_brightness`.
//! Watch the front-panel display brightness or the printed cyclic
//! values.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use antelope_manager_server::protocol::framing::{decode_frame, encode_frame, FrameError};

const SERVER: &str = "127.0.0.1:2030";

#[tokio::main]
async fn main() -> Result<()> {
    let mut sock = TcpStream::connect(SERVER)
        .await
        .with_context(|| format!("connect {SERVER}"))?;
    sock.set_nodelay(true)?;

    // 1. Handshake.
    let init_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("notes/samples/client_initialize_format.json");
    let init_bytes = std::fs::read(&init_path)
        .with_context(|| format!("read {}", init_path.display()))?;
    eprintln!("→ initialize_format ({} bytes)", init_bytes.len());
    sock.write_all(&encode_frame(&init_bytes)).await?;

    // 2. Read until we see one cyclic frame with brightness — record it.
    eprintln!("← waiting for first cyclic state…");
    let initial_brightness = read_until_brightness(&mut sock).await?;
    eprintln!("   initial brightness reported: {}", initial_brightness);

    // 3. Pick a target brightness clearly different from current.
    let target: u8 = if initial_brightness < 50 { 100 } else { 30 };
    eprintln!("→ set_brightness({})", target);
    let body = serde_json::to_vec(&serde_json::json!(["set_brightness", [target], {}]))?;
    sock.write_all(&encode_frame(&body)).await?;

    // 4. Read cyclic frames for ~3 s, look for the new brightness.
    eprintln!("← reading cyclic frames for 3 s…");
    let started = std::time::Instant::now();
    let mut latest = initial_brightness;
    let mut buf = vec![0u8; 64 * 1024];
    let mut accum = Vec::new();
    while started.elapsed() < Duration::from_secs(3) {
        if let Ok(Ok(n)) =
            tokio::time::timeout(Duration::from_millis(500), sock.read(&mut buf)).await
        {
            if n == 0 {
                break;
            }
            accum.extend_from_slice(&buf[..n]);
        }
        // Drain whatever full frames we have.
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
                            if b as u8 != latest {
                                eprintln!(
                                    "   cyclic brightness changed: {} → {}",
                                    latest, b
                                );
                                latest = b as u8;
                            }
                        }
                    }
                    cursor += consumed;
                }
                Err(FrameError::NeedHeader(_)) | Err(FrameError::Truncated { .. }) => break,
                Err(e) => {
                    eprintln!("decode error: {e}");
                    break;
                }
            }
        }
        accum.drain(..cursor);
    }

    if latest == target {
        eprintln!("✓ write SUCCEEDED — server adopted our value (now {})", latest);
    } else if latest != initial_brightness {
        eprintln!(
            "~ write CHANGED something — value moved {} → {} (target was {})",
            initial_brightness, latest, target
        );
    } else {
        eprintln!(
            "✗ write IGNORED — brightness still {} (we asked for {})",
            latest, target
        );
    }
    eprintln!(
        "   Restoring original brightness: set_brightness({})",
        initial_brightness
    );
    let body =
        serde_json::to_vec(&serde_json::json!(["set_brightness", [initial_brightness], {}]))?;
    sock.write_all(&encode_frame(&body)).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    Ok(())
}

/// Read frames until we get a cyclic frame containing a `brightness`
/// field, return that value.
async fn read_until_brightness(sock: &mut TcpStream) -> Result<u8> {
    let mut buf = vec![0u8; 64 * 1024];
    let mut accum = Vec::new();
    let started = std::time::Instant::now();
    loop {
        if started.elapsed() > Duration::from_secs(3) {
            anyhow::bail!("timeout waiting for cyclic frame with brightness");
        }
        let n = tokio::time::timeout(Duration::from_millis(800), sock.read(&mut buf))
            .await
            .map_err(|_| anyhow::anyhow!("read timeout"))??;
        if n == 0 {
            anyhow::bail!("server closed");
        }
        accum.extend_from_slice(&buf[..n]);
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
                            return Ok(b as u8);
                        }
                    }
                    cursor += consumed;
                }
                Err(FrameError::NeedHeader(_)) | Err(FrameError::Truncated { .. }) => break,
                Err(e) => return Err(anyhow::anyhow!("decode: {e}")),
            }
        }
        accum.drain(..cursor);
    }
}
