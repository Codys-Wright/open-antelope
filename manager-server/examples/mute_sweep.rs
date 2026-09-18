//! Visibility sweep: mute slots 1+2 on every mixer one at a time so we
//! can pinpoint which `mixer_id` corresponds to which UI label.
//!
//! Strategy: for each mixer 0..3, mute slots 1+2 for ~3s while we
//! ask the user which UI mixer's input 1+2 just lit up its mute
//! indicator. Then unmute and proceed.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use antelope_manager_server::protocol::framing::encode_frame;

const SERVER: &str = "127.0.0.1:2030";

#[tokio::main]
async fn main() -> Result<()> {
    let mut sock = TcpStream::connect(SERVER).await.context("connect")?;
    sock.set_nodelay(true)?;
    let init_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("notes/samples/client_initialize_format.json");
    let init = std::fs::read(&init_path)?;
    sock.write_all(&encode_frame(&init)).await?;
    drain_briefly(&mut sock, Duration::from_millis(400)).await;

    eprintln!("== mute sweep across all 4 mixers ==");
    eprintln!("watch the UI: each mixer N's Input 1+2 mute lights should");
    eprintln!("turn ON for ~3s, then OFF. Tell me which mixer fired which step.");

    for mixer_id in 0u8..=3u8 {
        eprintln!("");
        eprintln!("[step {mixer_id}] muting mixer_id={mixer_id} ch=1+2 NOW");
        // Mute on
        for (ch, sender, pan) in [(1u8, 1u8, 2u8), (2u8, 2u8, 62u8)] {
            let body = format!(
                r#"["set_mixer", [{mixer_id}, {ch}], {{"sender": {sender}, "level": 12, "pan": {pan}, "mute": 1, "solo": 0, "send": 96}}]"#
            );
            sock.write_all(&encode_frame(body.as_bytes())).await?;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;

        eprintln!("[step {mixer_id}] unmuting");
        for (ch, sender, pan) in [(1u8, 1u8, 2u8), (2u8, 2u8, 62u8)] {
            let body = format!(
                r#"["set_mixer", [{mixer_id}, {ch}], {{"sender": {sender}, "level": 3, "pan": {pan}, "mute": 0, "solo": 0, "send": 96}}]"#
            );
            sock.write_all(&encode_frame(body.as_bytes())).await?;
        }
        tokio::time::sleep(Duration::from_millis(800)).await;
    }
    eprintln!();
    eprintln!("done. tell me: did any UI mixer's input 1+2 mute light flash?");
    eprintln!("if so — which mixer (the step number) and which input number?");
    Ok(())
}

async fn drain_briefly(sock: &mut TcpStream, dur: Duration) {
    let mut buf = vec![0u8; 65536];
    let _ = tokio::time::timeout(dur, sock.read(&mut buf)).await;
}
