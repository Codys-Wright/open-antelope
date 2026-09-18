//! Toggle master mute via `set_mute(0, 1)` and watch the cyclic
//! state's `mute_left`/`mute_right` to see if it took effect.
//! If yes: we have authority for monitor section RPCs but not
//! mixer ones. If no: we have authority for nothing visible.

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

    let (ml0, mr0) = read_mute_pair(&mut sock).await?;
    eprintln!("baseline mute_left={ml0} mute_right={mr0}");

    eprintln!("→ set_mute(0, 1) — turn master mute ON");
    sock.write_all(&encode_frame(br#"["set_mute", [0, 1], {}]"#)).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (ml1, mr1) = read_mute_pair(&mut sock).await?;
    eprintln!("after set_mute(0,1): mute_left={ml1} mute_right={mr1}");

    if ml1 != ml0 || mr1 != mr0 {
        eprintln!("✓ master mute via set_mute() WORKED — UI mute light should be ON");
    } else {
        eprintln!("✗ master mute via set_mute() ALSO ignored");
    }

    eprintln!("→ holding for 5s — check master section in UI now");
    tokio::time::sleep(Duration::from_secs(5)).await;

    eprintln!("→ set_mute(0, 0) — restore");
    sock.write_all(&encode_frame(br#"["set_mute", [0, 0], {}]"#)).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (ml2, mr2) = read_mute_pair(&mut sock).await?;
    eprintln!("after restore: mute_left={ml2} mute_right={mr2}");
    Ok(())
}

async fn read_mute_pair(sock: &mut TcpStream) -> Result<(u64, u64)> {
    let mut buf = vec![0u8; 65536];
    let mut accum = Vec::new();
    let started = std::time::Instant::now();
    while started.elapsed() < Duration::from_secs(2) {
        let n = tokio::time::timeout(Duration::from_millis(500), sock.read(&mut buf)).await
            .map_err(|_| anyhow::anyhow!("timeout"))??;
        if n == 0 { anyhow::bail!("server closed") }
        accum.extend_from_slice(&buf[..n]);
        let mut cursor = 0;
        while cursor + 4 <= accum.len() {
            match decode_frame(&accum[cursor..]) {
                Ok((body, consumed)) => {
                    if let Ok(v) = serde_json::from_slice::<Value>(body) {
                        let c = v.get("contents");
                        let l = c.and_then(|c| c.get("mute_left")).and_then(|n| n.as_u64());
                        let r = c.and_then(|c| c.get("mute_right")).and_then(|n| n.as_u64());
                        if let (Some(l), Some(r)) = (l, r) { return Ok((l, r)) }
                    }
                    cursor += consumed;
                }
                Err(FrameError::NeedHeader(_)) | Err(FrameError::Truncated { .. }) => break,
                Err(_) => break,
            }
        }
        accum.drain(..cursor);
    }
    anyhow::bail!("no cyclic frame with mute fields within 2s")
}
