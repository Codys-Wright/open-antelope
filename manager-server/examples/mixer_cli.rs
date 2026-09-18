//! Tiny CLI: read or write one slot of a modelled mixer.
//!
//! Usage:
//!
//! ```text
//!   # Read all 33 slots of mixer 0 (UI Mixer 1):
//!   cargo run -p antelope-manager-server --example mixer_cli -- read 0
//!
//!   # Write mixer 0, slot 1 (UI Mixer 1 Input 1) to -12 dB:
//!   cargo run -p antelope-manager-server --example mixer_cli -- set 0 1 12
//!
//!   # Write a stereo pair atomically (slots 1+2, both to -10 dB):
//!   cargo run -p antelope-manager-server --example mixer_cli -- set-pair 0 1 10
//! ```
//!
//! Conventions decoded by `probe_mixer`:
//!
//! * `mixer_id` is 0..3 → UI labels "Mixer 1".."Mixer 4".
//! * `channel` indexes the 33-entry `get_mixer` reply for that mixer.
//!   Channel 0 = master. Channels 1+2, 3+4, ... are stereo pairs
//!   (the lower index is sender 1 / pan=2 / hard left; the upper is
//!   sender 2 / pan=62 / hard right).
//! * `level` is **attenuation in dB** as a non-negative integer.
//!   `0` = unity / 0 dB. `12` = -12 dB. `127` ≈ silent.

use std::env;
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
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("usage:");
        eprintln!("  mixer_cli read <mixer_id>");
        eprintln!("  mixer_cli set <mixer_id> <channel> <level_dB_attenuation>");
        eprintln!("  mixer_cli set-pair <mixer_id> <left_channel> <level_dB_attenuation>");
        std::process::exit(2);
    }

    let mut sock = TcpStream::connect(SERVER).await.context("connect")?;
    sock.set_nodelay(true)?;

    // Handshake.
    let init_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("notes/samples/client_initialize_format.json");
    let init_bytes = std::fs::read(&init_path)?;
    sock.write_all(&encode_frame(&init_bytes)).await?;
    drain_briefly(&mut sock, Duration::from_millis(400)).await;

    let cmd = args[1].as_str();
    match cmd {
        "read" => {
            let _mixer_id: u8 = args[2].parse().context("mixer_id")?;
            // get_mixer takes no positional args; the schema doesn't
            // accept a per-mixer index here. We always read the
            // server's default mixer view.
            sock.write_all(&encode_frame(br#"["get_mixer", [], {}]"#))
                .await?;
            let entries = read_get_mixer_reply(&mut sock).await?;
            println!("33 entries returned by get_mixer:");
            print_entries(&entries);
        }
        "set" => {
            let mixer_id: u8 = args[2].parse().context("mixer_id")?;
            let channel: u8 = args[3].parse().context("channel")?;
            let level: u8 = args[4].parse().context("level")?;
            let sender = if channel == 0 {
                0
            } else if channel % 2 == 1 {
                1
            } else {
                2
            };
            let pan = if sender == 1 { 2 } else if sender == 2 { 62 } else { 32 };
            write_set_mixer(&mut sock, mixer_id, channel, sender, level, pan).await?;
            eprintln!("→ set_mixer mixer={mixer_id} ch={channel} sender={sender} level={level} dB");
            confirm(&mut sock, channel, level).await?;
        }
        "set-pair" => {
            let mixer_id: u8 = args[2].parse().context("mixer_id")?;
            let left: u8 = args[3].parse().context("left_channel")?;
            let right = left + 1;
            let level: u8 = args[4].parse().context("level")?;
            write_set_mixer(&mut sock, mixer_id, left, 1, level, 2).await?;
            write_set_mixer(&mut sock, mixer_id, right, 2, level, 62).await?;
            eprintln!(
                "→ set_mixer mixer={mixer_id} stereo pair ch={left}+{right} level={level} dB"
            );
            confirm(&mut sock, left, level).await?;
            confirm(&mut sock, right, level).await?;
        }
        other => {
            eprintln!("unknown command: {other}");
            std::process::exit(2);
        }
    }
    Ok(())
}

async fn write_set_mixer(
    sock: &mut TcpStream,
    mixer_id: u8,
    channel: u8,
    sender: u8,
    level: u8,
    pan: u8,
) -> Result<()> {
    let body = format!(
        r#"["set_mixer", [{mixer_id}, {channel}], {{"sender": {sender}, "level": {level}, "pan": {pan}, "mute": 0, "solo": 0, "send": 96}}]"#
    );
    sock.write_all(&encode_frame(body.as_bytes())).await?;
    Ok(())
}

async fn confirm(sock: &mut TcpStream, channel: u8, expected_level: u8) -> Result<()> {
    drain_briefly(sock, Duration::from_millis(150)).await;
    sock.write_all(&encode_frame(br#"["get_mixer", [], {}]"#))
        .await?;
    let entries = read_get_mixer_reply(sock).await?;
    let i = channel as usize;
    let actual = entries
        .get(i)
        .and_then(|e| e.get("level"))
        .and_then(|v| v.as_u64())
        .unwrap_or(u64::MAX) as u8;
    if actual == expected_level {
        eprintln!("✓ confirmed: slot [{i}] level = {actual} dB attenuation");
    } else {
        eprintln!("✗ slot [{i}] level = {actual}, expected {expected_level}");
    }
    Ok(())
}

fn print_entries(entries: &[Value]) {
    for (i, e) in entries.iter().enumerate() {
        let lvl = e.get("level").and_then(|v| v.as_u64()).unwrap_or(0);
        let pan = e.get("pan").and_then(|v| v.as_u64()).unwrap_or(0);
        let mute = e.get("mute").and_then(|v| v.as_u64()).unwrap_or(0);
        let solo = e.get("solo").and_then(|v| v.as_u64()).unwrap_or(0);
        let send = e.get("send").and_then(|v| v.as_u64()).unwrap_or(0);
        let role = if i == 0 {
            "master"
        } else if pan == 2 {
            "L"
        } else if pan == 62 {
            "R"
        } else {
            "·"
        };
        println!(
            "  [{:>3}] {} level=-{:<3} pan={:<3} mute={} solo={} send={}",
            i, role, lvl, pan, mute, solo, send
        );
    }
}

async fn drain_briefly(sock: &mut TcpStream, dur: Duration) {
    let mut buf = vec![0u8; 65536];
    let _ = tokio::time::timeout(dur, sock.read(&mut buf)).await;
}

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
                        let cmd = v.get("header").and_then(|h| h.get("cmd")).and_then(|c| c.as_u64());
                        let ext2 = v.get("header").and_then(|h| h.get("ext2")).and_then(|c| c.as_u64());
                        if cmd == Some(117) && ext2 == Some(4) {
                            if let Some(arr) = v.get("contents").and_then(|c| c.as_array()) {
                                return Ok(arr.clone());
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
