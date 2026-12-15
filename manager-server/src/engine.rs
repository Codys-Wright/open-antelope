//! The per-device engine: Antelope's `HWDevice` + `ReportFactory` +
//! `DeviceServer` threads, on tokio.
//!
//! - one request in flight ([`Engine::request`]): drain stale replies,
//!   write, wait up to the timeout for the matching reply;
//! - device traffic routing: 0x1f75 reassembly, replies, cyclic reports
//!   (kept latest per id), controller events, firmware debug text, unknown
//!   reports (notes/2026-12-14_device-protocol.md §3.1);
//! - the cyclic merge: every ~33 ms, the latest report of each cyclic id
//!   decoded with the client's layouts and merged into one JSON envelope;
//! - the passport / firmware handshake.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde_json::{json, Map, Value};
use thiserror::Error;
use tokio::sync::{broadcast, mpsc, watch};
use tracing::{debug, error, info, warn};

use crate::backend::DeviceLink;
use crate::codec::report::{
    decode_controller_event, envelope, ReportError, DAEMON_LOCAL_IDS, HEADER_LEN, NEVER_FORWARD,
};
use crate::codec::segment::{Fed, Reassembler};
use crate::codec::{layout, Factory, Header, Route};
use crate::guard::{Guard, Verdict};

#[derive(Clone)]
pub struct EngineConfig {
    /// Refuse everything but pure `get_*` reads (0x74).
    pub read_only: bool,
    /// Reply timeout (Antelope: 3 s).
    pub request_timeout: Duration,
    /// Cyclic merge period (Antelope: 33 ms).
    pub cyclic_interval: Duration,
    /// Deny-list, selector log and circuit breaker.
    pub guard: Option<Arc<Guard>>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            read_only: false,
            request_timeout: Duration::from_secs(3),
            cyclic_interval: Duration::from_millis(33),
            guard: None,
        }
    }
}

/// What the handshake learned; announced to clients.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub device_name: String,
    pub serial_number: String,
    pub hardware_version: String,
    pub firmware_version: String,
}

#[derive(Debug, Error)]
pub enum RequestError {
    #[error("unknown request `{0}`")]
    Unknown(String),
    #[error("refused: {0}")]
    Refused(String),
    #[error(transparent)]
    Encode(#[from] ReportError),
    #[error("{0}: no reply within {1:?}")]
    Timeout(String, Duration),
    #[error("{0}: device answered with status reply {1:#x}")]
    StatusReply(String, u32),
    #[error("{0}: reply shorter than its layout")]
    ShortReply(String),
    #[error("device link closed")]
    DeviceGone,
}

/// A successful request.
#[derive(Debug, Clone)]
pub struct Outcome {
    /// The `single` envelope for requests with `returns`.
    pub reply: Option<Value>,
    /// The schema asks for `auto_send_notification`.
    pub auto_notify: bool,
}

pub struct Engine {
    cfg: EngineConfig,
    to_device: mpsc::Sender<Vec<u8>>,
    /// Locking it is "one request in flight".
    replies: tokio::sync::Mutex<mpsc::UnboundedReceiver<Vec<u8>>>,
    factory: Arc<RwLock<Factory>>,
    latest: Arc<Mutex<HashMap<u32, Vec<u8>>>>,
    events: broadcast::Sender<Arc<str>>,
    info: RwLock<Option<DeviceInfo>>,
    closed: watch::Receiver<bool>,
    format_logged: AtomicBool,
}

impl Engine {
    /// Start routing device traffic and the cyclic merge.
    pub fn start(link: DeviceLink, cfg: EngineConfig) -> Arc<Engine> {
        let DeviceLink {
            to_device,
            from_device,
        } = link;
        let (reply_tx, reply_rx) = mpsc::unbounded_channel();
        let (events, _) = broadcast::channel(256);
        let (closed_tx, closed) = watch::channel(false);
        let engine = Arc::new(Engine {
            cfg,
            to_device,
            replies: tokio::sync::Mutex::new(reply_rx),
            factory: Arc::new(RwLock::new(Factory::new())),
            latest: Arc::new(Mutex::new(HashMap::new())),
            events,
            info: RwLock::new(None),
            closed,
            format_logged: AtomicBool::new(false),
        });
        tokio::spawn(rx_loop(
            Arc::clone(&engine),
            from_device,
            reply_tx,
            closed_tx,
        ));
        tokio::spawn(merge_loop(Arc::downgrade(&engine)));
        engine
    }

    pub fn config(&self) -> &EngineConfig {
        &self.cfg
    }

    /// JSON frames for every client: merged cyclic, unknown reports,
    /// controller events.
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<str>> {
        self.events.subscribe()
    }

    /// Resolves when the device link has closed.
    pub async fn closed(&self) {
        let mut c = self.closed.clone();
        let _ = c.wait_for(|v| *v).await;
    }

    pub fn device_info(&self) -> Option<DeviceInfo> {
        self.info.read().unwrap().clone()
    }

    pub fn format_version(&self) -> Option<i64> {
        let f = self.factory.read().unwrap();
        f.is_initialized().then(|| f.version())
    }

    /// `initialize_format` (never sent to the device).
    pub fn initialize_format(&self, fmt: &Value) -> Result<bool, ReportError> {
        let taken = self.factory.write().unwrap().initialize_format(fmt)?;
        if taken {
            let f = self.factory.read().unwrap();
            info!(version = f.version(), requests = f.requests().count(), cyclic = ?f.cyclic_ids().collect::<Vec<_>>(), "report format installed");
            self.format_logged.store(true, Ordering::Relaxed);
        } else {
            debug!("initialize_format: kept the current format");
        }
        Ok(taken)
    }

    /// `update_format` (merge request definitions).
    pub fn update_format(&self, reqs: &Value) -> Result<(), ReportError> {
        self.factory.write().unwrap().update_format(reqs)
    }

    /// Send one schema request; for requests with `returns`, wait for the
    /// reply and return its `single` envelope.
    pub async fn request(
        &self,
        name: &str,
        args: &[Value],
        kwargs: &Map<String, Value>,
    ) -> Result<Outcome, RequestError> {
        let req = self
            .factory
            .read()
            .unwrap()
            .request(name)
            .cloned()
            .ok_or_else(|| RequestError::Unknown(name.to_owned()))?;
        let auto_notify = req.auto_notify;
        let report = req.encode(args, kwargs)?;
        let sent = Header::parse(&report).expect("encode makes a header");
        let guard = self.cfg.guard.as_deref();
        let record = |v: Verdict| {
            if let Some(g) = guard {
                g.record(name, &sent, v);
            }
        };
        let zero_reply = || {
            req.returns.as_ref().map(|ty| {
                let h = Header {
                    id: req.report_id + 1,
                    length: (HEADER_LEN + ty.size()) as u32,
                    ext2: sent.ext2,
                    ext3: sent.ext3,
                };
                envelope("single", h, layout::decode(ty, &vec![0u8; ty.size()], 0))
            })
        };
        if NEVER_FORWARD.contains(&name) {
            record(Verdict::RefusedNeverForward);
            return Err(RequestError::Refused(format!(
                "{name} (firmware/boot command) is not supported"
            )));
        }

        if DAEMON_LOCAL_IDS.contains(&req.report_id) {
            // The macOS driver daemon answers these itself (driver latency).
            // Our driver has no such settings: report zeros, swallow sets.
            debug!(name, "daemon-local request answered locally");
            record(Verdict::Local);
            return Ok(Outcome {
                reply: zero_reply(),
                auto_notify: false,
            });
        }
        if self.cfg.read_only && !req.is_pure_read() {
            record(Verdict::RefusedWrite);
            warn!(
                name,
                ?args,
                ?kwargs,
                report_id = format_args!("{:#x}", req.report_id),
                "read-only: refused"
            );
            return Err(RequestError::Refused(format!(
                "read-only server: {name} would write to the device"
            )));
        }
        if guard.is_some_and(|g| g.denies(&sent)) || crate::guard::is_known_wedge(&report) {
            record(Verdict::DeniedGet);
            warn!(
                name,
                ext2 = sent.ext2,
                ext3 = sent.ext3,
                "deny-list: get not forwarded, answered locally with zeros"
            );
            return Ok(Outcome {
                reply: zero_reply(),
                auto_notify: false,
            });
        }
        if guard.is_some_and(Guard::tripped) {
            record(Verdict::Tripped);
            return Err(RequestError::Refused(
                "device stopped answering; circuit breaker tripped (restart the server)".into(),
            ));
        }
        record(Verdict::Forwarded);
        info!(
            name,
            id = format_args!("{:#x}", sent.id),
            ext2 = sent.ext2,
            ext3 = sent.ext3,
            len = sent.length,
            "forward"
        );

        let mut replies = self.replies.lock().await;
        let mut stale = 0;
        while replies.try_recv().is_ok() {
            stale += 1;
        }
        if stale > 0 {
            debug!(stale, "drained stale replies");
        }
        self.to_device
            .send(report)
            .await
            .map_err(|_| RequestError::DeviceGone)?;
        debug!(
            name,
            id = format_args!("{:#x}", sent.id),
            len = sent.length,
            ext2 = sent.ext2,
            ext3 = sent.ext3,
            "request"
        );
        if !req.expects_reply() {
            return Ok(Outcome {
                reply: None,
                auto_notify,
            });
        }
        let deadline = tokio::time::Instant::now() + self.cfg.request_timeout;
        loop {
            let got = tokio::time::timeout_at(deadline, replies.recv()).await;
            let rep = match got {
                Err(_) => {
                    if let Some(g) = guard {
                        g.note_timeout(name);
                    }
                    return Err(RequestError::Timeout(
                        name.to_owned(),
                        self.cfg.request_timeout,
                    ))
                }
                Ok(None) => return Err(RequestError::DeviceGone),
                Ok(Some(r)) => r,
            };
            let Some(h) = Header::parse(&rep) else {
                continue;
            };
            if req.matches_reply(&sent, &h) {
                if let Some(g) = guard {
                    g.note_reply();
                }
                let contents = req
                    .decode_reply(&rep)
                    .ok_or_else(|| RequestError::ShortReply(name.to_owned()))?;
                debug!(
                    name,
                    cmd = format_args!("{:#x}", h.id),
                    ext2 = h.ext2,
                    ext3 = h.ext3,
                    "reply"
                );
                return Ok(Outcome {
                    reply: Some(envelope("single", h, contents)),
                    auto_notify,
                });
            }
            // The Galaxy 32 sets bit 31 on `ext2` too (get_daw_mode:
            // id 0x80000075, ext2 0x80000013).
            if h.is_status_reply() && h.ext2 & 0x7fff_ffff == sent.ext2 {
                if let Some(g) = guard {
                    g.note_reply();
                }
                return Err(RequestError::StatusReply(name.to_owned(), h.id));
            }
            debug!(name, got = ?h, "skipping a reply that does not match");
        }
    }

    /// Antelope's `_get_device_info`: `get_passport` (serial must be 8..20
    /// digits), then `get_firmware`, up to 5 tries each.
    pub async fn handshake(&self) -> Result<DeviceInfo, RequestError> {
        let none = Map::new();
        let mut passport = None;
        let mut last_err = RequestError::Timeout("get_passport".into(), self.cfg.request_timeout);
        for attempt in 1..=5 {
            match self.request("get_passport", &[], &none).await {
                Ok(Outcome {
                    reply: Some(env), ..
                }) => {
                    let c = &env["contents"];
                    let serial = c["serial_number"].as_str().unwrap_or("").to_owned();
                    if (8..=20).contains(&serial.len())
                        && serial.chars().all(|ch| ch.is_ascii_digit())
                    {
                        passport = Some(c.clone());
                        break;
                    }
                    warn!(attempt, ?c, "passport with an invalid serial");
                }
                Ok(_) => {}
                Err(e @ RequestError::DeviceGone) => return Err(e),
                Err(e) => {
                    warn!(attempt, error = %e, "get_passport failed");
                    last_err = e;
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let passport = passport.ok_or(last_err)?;
        let mut firmware_version = "0.00".to_owned();
        for attempt in 1..=5 {
            match self.request("get_firmware", &[], &none).await {
                Ok(Outcome {
                    reply: Some(env), ..
                }) => {
                    let c = &env["contents"];
                    let major = c["major_ver"].as_u64().unwrap_or(0);
                    let minor = c["minor_ver"].as_u64().unwrap_or(0);
                    firmware_version = if major == 0xff {
                        let bytes: Vec<u8> = c["ascii_version"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_u64)
                            .map(|b| b as u8)
                            .take_while(|&b| b != 0)
                            .collect();
                        String::from_utf8_lossy(&bytes).into_owned()
                    } else {
                        format!("{major}.{minor:02}")
                    };
                    break;
                }
                Ok(_) => {}
                Err(e @ RequestError::DeviceGone) => return Err(e),
                Err(e) => warn!(attempt, error = %e, "get_firmware failed"),
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let s = |k: &str| passport[k].as_str().unwrap_or("").to_owned();
        let info = DeviceInfo {
            device_name: s("device_name"),
            serial_number: s("serial_number"),
            hardware_version: s("hardware_version"),
            firmware_version,
        };
        info!(?info, "device handshake complete");
        *self.info.write().unwrap() = Some(info.clone());
        Ok(info)
    }

    /// The merged cyclic envelope from the latest reports, `None` before a
    /// format or before any cyclic report. Ids are merged in the order the
    /// client format declares them, so the header is the 0x73 state's.
    pub fn merged_cyclic(&self) -> Option<Value> {
        let f = self.factory.read().unwrap();
        if !f.is_initialized() {
            return None;
        }
        let latest = self.latest.lock().unwrap();
        let mut header = None;
        let mut contents = Map::new();
        for id in f.cyclic_ids() {
            let Some(rep) = latest.get(&id) else { continue };
            let Some((h, c)) = f.decode_cyclic(rep) else {
                continue;
            };
            header.get_or_insert(h);
            contents.extend(c);
        }
        Some(envelope("cyclic", header?, Value::Object(contents)))
    }
}

async fn rx_loop(
    engine: Arc<Engine>,
    mut from_device: mpsc::Receiver<Vec<u8>>,
    reply_tx: mpsc::UnboundedSender<Vec<u8>>,
    closed: watch::Sender<bool>,
) {
    let mut reasm = Reassembler::new();
    let mut unknown_seen = HashSet::new();
    while let Some(raw) = from_device.recv().await {
        let report = match reasm.feed(&raw) {
            Fed::Partial => continue,
            Fed::Whole(r) | Fed::Reassembled(r) => r,
        };
        let (route, initialized) = {
            let f = engine.factory.read().unwrap();
            (f.classify(&report), f.is_initialized())
        };
        let h = Header::parse(&report);
        match route {
            Route::Drop => {}
            Route::Reply => {
                let _ = reply_tx.send(report);
            }
            Route::ControllerEvent => {
                if let Some(env) = decode_controller_event(&report) {
                    let _ = engine.events.send(env.to_string().into());
                }
            }
            Route::Cyclic => {
                engine.latest.lock().unwrap().insert(h.unwrap().id, report);
            }
            Route::DebugText | Route::Unknown => {
                let h = h.unwrap();
                if route == Route::DebugText {
                    let end = (h.length as usize).clamp(HEADER_LEN, report.len());
                    info!(
                        "DBG: {}",
                        String::from_utf8_lossy(&report[HEADER_LEN..end]).trim_end_matches('\0')
                    );
                } else if unknown_seen.insert(h.id) {
                    warn!(
                        cmd = format_args!("{:#x}", h.id),
                        len = report.len(),
                        "unknown report from the device (forwarded to clients as `unknown`)"
                    );
                }
                if initialized {
                    let contents: Vec<Value> =
                        report[HEADER_LEN..].iter().map(|&b| json!(b)).collect();
                    let _ = engine.events.send(
                        envelope("unknown", h, Value::Array(contents))
                            .to_string()
                            .into(),
                    );
                }
            }
        }
    }
    error!("device link closed");
    let _ = closed.send(true);
}

async fn merge_loop(engine: std::sync::Weak<Engine>) {
    let period = match engine.upgrade() {
        Some(e) => e.cfg.cyclic_interval,
        None => return,
    };
    let mut tick = tokio::time::interval(period);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let Some(engine) = engine.upgrade() else {
            return;
        };
        if engine.events.receiver_count() == 0 {
            continue;
        }
        if let Some(env) = engine.merged_cyclic() {
            let _ = engine.events.send(env.to_string().into());
        }
    }
}
