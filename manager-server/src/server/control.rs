//! Device control service: Antelope's `device_request_handle`.

use std::net::SocketAddr;
use std::sync::Arc;

use serde_json::{json, Map, Value};
use tracing::{debug, info, warn};

use super::hub::Service;
use super::Shared;
use crate::engine::{Outcome, RequestError};

/// Antelope's boot report size for the Galaxy 32 (`get_boot_data_size`).
const BOOT_DATA_SIZE: u64 = 304;

pub fn rejection() -> String {
    json!({"type": "rejection", "protocol_version": 1,
           "contents": "This server is set up to reject incoming remote connections."})
    .to_string()
}

/// The envelope Antelope sends when a `get_*` fails. We add `error` with
/// the reason; clients key on `COMMAND_STATUS`.
fn fail(reason: &str) -> String {
    json!({"type": "single", "contents": "", "COMMAND_STATUS": "FAIL", "error": reason}).to_string()
}

fn notification(contents: Value) -> Arc<str> {
    json!({"type": "notification", "protocol_version": 1, "contents": contents})
        .to_string()
        .into()
}

/// `[command, args, kwargs]` (args/kwargs optional).
pub fn parse_call(body: &[u8]) -> Option<(String, Vec<Value>, Map<String, Value>)> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let a = v.as_array()?;
    let cmd = a.first()?.as_str()?.to_owned();
    let args = a
        .get(1)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let kwargs = a
        .get(2)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    Some((cmd, args, kwargs))
}

pub async fn handle(shared: &Arc<Shared>, id: u64, peer: SocketAddr, body: &[u8]) {
    let Some((cmd, args, kwargs)) = parse_call(body) else {
        debug!(%peer, "ignoring a frame that is not [command, args, kwargs]");
        return;
    };
    if !shared.accepts(peer.ip()) {
        shared.hub.send_to(id, rejection().into()).await;
        return;
    }
    let engine = &shared.engine;
    match cmd.as_str() {
        "initialize_format" => match args.first().map(|f| engine.initialize_format(f)) {
            Some(Ok(taken)) => info!(%peer, taken, "initialize_format"),
            Some(Err(e)) => warn!(%peer, error = %e, "initialize_format rejected"),
            None => warn!(%peer, "initialize_format without a format"),
        },
        "update_format" => match args.first().map(|f| engine.update_format(f)) {
            Some(Ok(())) => info!(%peer, "update_format"),
            Some(Err(e)) => warn!(%peer, error = %e, "update_format rejected"),
            None => {}
        },
        "send_notification" => {
            if let Some(c) = kwargs.get("contents") {
                shared
                    .hub
                    .broadcast(Service::Control, Some(id), notification(c.clone()));
            }
        }
        "get_boot_data_size" => {
            let r = json!({"type": "single", "contents": {"size": BOOT_DATA_SIZE}});
            shared.hub.send_to(id, r.to_string().into()).await;
        }
        "get_upload_status" => {
            let r = json!({"type": "single", "contents": {"progress": 0, "status": 0}});
            shared.hub.send_to(id, r.to_string().into()).await;
        }
        "upload_file" | "upload_stop" => {
            warn!(%peer, cmd, "firmware upload is not supported by this server; ignored");
            let r = json!({"type": "error", "contents": format!("{cmd}: firmware upload is not supported")});
            shared.hub.send_to(id, r.to_string().into()).await;
        }
        _ => request(shared, id, peer, cmd, args, kwargs).await,
    }
}

async fn request(
    shared: &Arc<Shared>,
    id: u64,
    peer: SocketAddr,
    cmd: String,
    args: Vec<Value>,
    kwargs: Map<String, Value>,
) {
    match shared.engine.request(&cmd, &args, &kwargs).await {
        Ok(Outcome { reply, auto_notify }) => {
            if let Some(env) = reply {
                shared.hub.send_to(id, env.to_string().into()).await;
            }
            if auto_notify {
                let n = notification(json!([cmd, args, kwargs]));
                shared.hub.broadcast(Service::Control, Some(id), n);
            }
        }
        Err(e) => {
            match &e {
                RequestError::Refused(_) => {} // logged by the engine
                RequestError::Unknown(_) => debug!(%peer, cmd, "unknown request"),
                _ => warn!(%peer, cmd, error = %e, "request failed"),
            }
            let msg = e.to_string();
            let out = if cmd.starts_with("get_") {
                fail(&msg)
            } else {
                json!({"type": "error", "contents": msg}).to_string()
            };
            shared.hub.send_to(id, out.into()).await;
        }
    }
}
