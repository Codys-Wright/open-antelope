//! Read-then-write-then-re-read diagnostic for `set_mixer`.
//!
//! Goal: empirically pin down (a) which `mixer_id` value maps to
//! which UI mixer, (b) the `channel` indexing convention, and
//! (c) the unit/encoding of `level`.
//!
//! Strategy:
//!
//! 1. Send `get_mixer` (no args, no kwargs) and decode the reply —
//!    schema declares it returns 33 entries (likely 32 strips + 1
//!    master per mixer). Print the current `level` of every entry.
//! 2. Pick a sentinel level value that's clearly different from
//!    every entry's current value (so we can locate the change).
//! 3. Write `set_mixer(0, 1, sender=1, level=<sentinel>, …)`.
//! 4. Re-call `get_mixer` and find the entry whose `level` flipped
//!    to the sentinel — that's the slot our write actually addressed.
//! 5. Restore the original value.
//!
//! Output answers: "mixer_id=0,channel=1,sender=1 in our wire call =
//! UI Mixer X / Strip Y / Sender Z".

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
    let mut sock = TcpStream::connect(SERVER).await.context("connect")?;
    sock.set_nodelay(true)?;

    // Handshake
    let init_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("notes/samples/client_initialize_format.json");
    let init_bytes = std::fs::read(&init_path)?;
    sock.write_all(&encode_frame(&init_bytes)).await?;
    eprintln!("→ initialize_format ({} bytes)", init_bytes.len());

    // Drain handshake replies
    drain_briefly(&mut sock, Duration::from_millis(500)).await;

    // Step 1: get_mixer
    eprintln!();
    eprintln!("→ get_mixer (read current state)");
    sock.write_all(&encode_frame(br#"["get_mixer", [], {}]"#))
        .await?;
    let entries_before = read_get_mixer_reply(&mut sock).await?;
    eprintln!("  got {} entries from get_mixer:", entries_before.len());
    print_entries(&entries_before, 0..entries_before.len());

    // Step 2: pick a sentinel level not present anywhere
    let used: std::collections::HashSet<u8> = entries_before
        .iter()
        .filter_map(|e| e.get("level").and_then(|v| v.as_u64()).map(|n| n as u8))
        .collect();
    let sentinel: u8 = (1..=200u8).find(|n| !used.contains(n)).unwrap_or(99);
    eprintln!();
    eprintln!("  picked sentinel level value = {sentinel} (not present in any entry)");

    // Save original of slot (0, 1, sender=1) so we can restore.
    let orig_entry = entries_before.get(0).cloned();

    // Step 3: write
    let body = format!(
        r#"["set_mixer", [0, 1], {{"sender": 1, "level": {sentinel}, "pan": 32, "mute": 0, "solo": 0, "send": 96}}]"#
    );
    eprintln!();
    eprintln!("→ {}", body);
    sock.write_all(&encode_frame(body.as_bytes())).await?;
    drain_briefly(&mut sock, Duration::from_millis(300)).await;

    // Step 4: re-read
    eprintln!();
    eprintln!("→ get_mixer (re-read)");
    sock.write_all(&encode_frame(br#"["get_mixer", [], {}]"#))
        .await?;
    let entries_after = read_get_mixer_reply(&mut sock).await?;

    // Find changed entry
    let mut changed = vec![];
    for (i, (a, b)) in entries_before.iter().zip(entries_after.iter()).enumerate() {
        if a.get("level") != b.get("level") {
            changed.push((
                i,
                a.get("level").cloned().unwrap_or(Value::Null),
                b.get("level").cloned().unwrap_or(Value::Null),
            ));
        }
    }

    eprintln!();
    eprintln!("=== changed entries ===");
    if changed.is_empty() {
        eprintln!("  (none — write was silently ignored)");
    } else {
        for (i, before, after) in &changed {
            eprintln!("  entry index {i}: level {before} → {after}");
        }
    }

    // Step 5: restore original at slot (0, 1)
    if let Some(orig) = orig_entry {
        let lvl = orig.get("level").and_then(|v| v.as_u64()).unwrap_or(0);
        let pan = orig.get("pan").and_then(|v| v.as_u64()).unwrap_or(32);
        let mute = orig.get("mute").and_then(|v| v.as_u64()).unwrap_or(0);
        let solo = orig.get("solo").and_then(|v| v.as_u64()).unwrap_or(0);
        let send = orig.get("send").and_then(|v| v.as_u64()).unwrap_or(96);
        let restore = format!(
            r#"["set_mixer", [0, 1], {{"sender": 1, "level": {lvl}, "pan": {pan}, "mute": {mute}, "solo": {solo}, "send": {send}}}]"#
        );
        eprintln!();
        eprintln!("→ restore: {}", restore);
        sock.write_all(&encode_frame(restore.as_bytes())).await?;
    }

    Ok(())
}

fn print_entries(entries: &[Value], range: std::ops::Range<usize>) {
    for i in range {
        if i >= entries.len() {
            break;
        }
        let e = &entries[i];
        let lvl = e.get("level").map(|v| v.to_string()).unwrap_or("?".into());
        let pan = e.get("pan").map(|v| v.to_string()).unwrap_or("?".into());
        let mute = e.get("mute").map(|v| v.to_string()).unwrap_or("?".into());
        eprintln!("  [{i:3}] level={lvl:>4}  pan={pan:>3}  mute={mute}");
    }
}

async fn drain_briefly(sock: &mut TcpStream, dur: Duration) {
    let mut buf = vec![0u8; 65536];
    let _ = tokio::time::timeout(dur, sock.read(&mut buf)).await;
}

/// Wait for a single-frame reply with cmd 117 ext2 ~ 4 (the schema
/// declares get_mixer header.ext2=4) carrying mixer entries.
async fn read_get_mixer_reply(sock: &mut TcpStream) -> Result<Vec<Value>> {
    let mut buf = vec![0u8; 256 * 1024];
    let mut accum = Vec::new();
    let started = std::time::Instant::now();
    while started.elapsed() < Duration::from_secs(3) {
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
                        let cmd = v
                            .get("header")
                            .and_then(|h| h.get("cmd"))
                            .and_then(|c| c.as_u64());
                        let ext2 = v
                            .get("header")
                            .and_then(|h| h.get("ext2"))
                            .and_then(|c| c.as_u64());
                        if cmd == Some(117) && ext2 == Some(4) {
                            // get_mixer reply
                            if let Some(arr) = v.get("contents").and_then(|c| c.as_array()) {
                                return Ok(arr.clone());
                            }
                            // Or it could be wrapped differently
                            if let Some(c) = v.get("contents") {
                                eprintln!("  cmd 117/ext2=4 contents shape: {}",
                                    if c.is_object() { "object" } else if c.is_array() { "array" } else { "scalar" });
                                if let Some(obj) = c.as_object() {
                                    eprintln!("  keys: {:?}", obj.keys().collect::<Vec<_>>());
                                }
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
    anyhow::bail!("no get_mixer reply within 3s")
}
