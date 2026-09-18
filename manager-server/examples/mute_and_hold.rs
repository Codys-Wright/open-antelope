//! Mute mixer 0 inputs 1+2 and leave them muted (no restore).

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use antelope_manager_server::protocol::framing::encode_frame;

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
    let mut buf = vec![0u8; 65536];
    let _ = tokio::time::timeout(Duration::from_millis(400), sock.read(&mut buf)).await;

    // Try every mixer 0..3, both senders, mute=1
    for mixer_id in 0u8..=3u8 {
        for (ch, sender, pan) in [(1u8, 1u8, 2u8), (2u8, 2u8, 62u8)] {
            let body = format!(
                r#"["set_mixer", [{mixer_id}, {ch}], {{"sender": {sender}, "level": 3, "pan": {pan}, "mute": 1, "solo": 0, "send": 96}}]"#
            );
            sock.write_all(&encode_frame(body.as_bytes())).await?;
            eprintln!("→ muted mixer_id={mixer_id} ch={ch}");
        }
    }
    // Hold the connection open briefly so writes flush, then exit (server keeps state)
    tokio::time::sleep(Duration::from_millis(300)).await;
    eprintln!("done — mute=1 sent for all 4 mixers, inputs 1+2. Connection closing.");
    Ok(())
}
