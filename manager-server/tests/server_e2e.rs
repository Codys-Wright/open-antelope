//! The whole server (TCP services + engine) against the simulated Galaxy,
//! driven by a minimal client that behaves like patchbay's
//! `patchbay_antelope::Client` (FastTrackStudios/patchbay
//! features/patchbay/antelope): it replays Antelope's captured
//! `initialize_format`, expects a cyclic frame within 2 s, correlates
//! `single` replies by `(ext2, ext3)` and treats header-less
//! `COMMAND_STATUS: FAIL` as a failed read. The same scenarios as
//! patchbay's tests/fake_server.rs, but answered by this server.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use antelope_manager_server::backend::fake::{FakeBackend, FakeState};
use antelope_manager_server::backend::DeviceBackend;
use antelope_manager_server::engine::{DeviceInfo, Engine, EngineConfig};
use antelope_manager_server::protocol::framing::{decode_frame, encode_frame};
use antelope_manager_server::samples::{self, CLIENT_INITIALIZE_FORMAT};
use antelope_manager_server::server::{self, announcer, BackendMeta, ServerConfig, ServerHandle};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

struct Rig {
    server: ServerHandle,
    fake: Arc<Mutex<FakeState>>,
}

async fn rig(read_only: bool, timeout: Duration) -> Rig {
    rig_guarded(read_only, timeout, None).await
}

async fn rig_guarded(
    read_only: bool,
    timeout: Duration,
    guard: Option<Arc<antelope_manager_server::guard::Guard>>,
) -> Rig {
    let backend = FakeBackend::galaxy32()
        .read_only(read_only)
        .cyclic_period(Duration::from_millis(20));
    let fake = Arc::clone(&backend.state);
    let meta = BackendMeta {
        describe: backend.describe(),
        connection_type: "Thunderbolt".into(),
        vendor_id: 0x1d4b,
        product_id: 0xa2d0,
    };
    let link = Box::new(backend).start().unwrap();
    let engine = Engine::start(
        link,
        EngineConfig {
            read_only,
            request_timeout: timeout,
            guard,
            ..EngineConfig::default()
        },
    );
    let cfg = ServerConfig {
        admin_port: 0,
        control_port: 0,
        announce: false,
        ..ServerConfig::default()
    };
    let server = server::start(cfg, engine, meta).await.unwrap();
    Rig { server, fake }
}

struct Client {
    sock: TcpStream,
    buf: Vec<u8>,
}

impl Client {
    async fn connect(addr: SocketAddr) -> Client {
        let sock = TcpStream::connect(addr).await.unwrap();
        sock.set_nodelay(true).unwrap();
        Client {
            sock,
            buf: Vec::new(),
        }
    }

    /// Connect and replay the captured handshake, like patchbay's client.
    async fn panel(addr: SocketAddr) -> Client {
        let mut c = Client::connect(addr).await;
        c.send_raw(CLIENT_INITIALIZE_FORMAT.as_bytes()).await;
        let first = c
            .next(Duration::from_secs(2))
            .await
            .expect("a frame within 2 s of the handshake");
        assert_eq!(first["type"], "cyclic", "{first}");
        c
    }

    async fn send_raw(&mut self, body: &[u8]) {
        self.sock.write_all(&encode_frame(body)).await.unwrap();
    }

    async fn call(&mut self, method: &str, args: Value, kwargs: Value) {
        self.send_raw(json!([method, args, kwargs]).to_string().as_bytes())
            .await;
    }

    async fn next(&mut self, within: Duration) -> Option<Value> {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            if let Ok((body, used)) = decode_frame(&self.buf) {
                let v = serde_json::from_slice(body).unwrap();
                self.buf.drain(..used);
                return Some(v);
            }
            let mut chunk = [0u8; 65536];
            let n = tokio::time::timeout_at(deadline, self.sock.read(&mut chunk))
                .await
                .ok()?
                .unwrap();
            if n == 0 {
                return None;
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }

    /// Next frame that is not a cyclic push.
    async fn next_non_cyclic(&mut self, within: Duration) -> Option<Value> {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let v = self.next(left).await?;
            if v["type"] != "cyclic" {
                return Some(v);
            }
        }
    }
}

fn key(v: &Value) -> (u64, u64) {
    (
        v["header"]["ext2"].as_u64().unwrap(),
        v["header"]["ext3"].as_u64().unwrap(),
    )
}

const T: Duration = Duration::from_secs(3);

#[tokio::test]
async fn handshake_learns_the_passport_and_announces_it() {
    let r = rig(true, T).await;
    let addr = r.server.control_addr().await;
    assert_ne!(addr.port(), r.server.admin_addr().port());
    let info = r.server.shared.engine.device_info().unwrap();
    assert_eq!(
        info,
        DeviceInfo {
            device_name: "Galaxy32".into(),
            serial_number: "4202524000109".into(),
            hardware_version: "11.4".into(),
            firmware_version: "8.24".into()
        }
    );
    let a = announcer::control_announce(&r.server.shared, "192.168.0.38".parse().unwrap()).unwrap();
    let j = serde_json::to_value(&a).unwrap();
    assert_eq!(j["type"], "_antelope_control._tcp.local.");
    assert_eq!(j["port"], addr.port());
    assert_eq!(j["properties"]["serial_number"], "4202524000109");
    assert_eq!(j["properties"]["firmware_version"], "8.24");
    assert_eq!(j["properties"]["product_id"], "0xa2d0");
    assert_eq!(j["properties"]["mode"], "app");
    assert!(
        a.name.starts_with("Galaxy32, SN: 4202524000109 uuid: "),
        "{}",
        a.name
    );
    assert!(
        a.name.ends_with(&format!(
            "address: 192-168-0-38:{}._antelope_control._tcp.local.",
            addr.port()
        )),
        "{}",
        a.name
    );
    // Handshake = get_passport then get_firmware, nothing else.
    let written = r.fake.lock().unwrap().written.clone();
    let hdrs: Vec<String> = written
        .iter()
        .map(|w| w[..16].iter().map(|b| format!("{b:02x}")).collect())
        .collect();
    assert_eq!(
        hdrs,
        [
            "74000000100000000100000000000000",
            "74000000100000000000000000000000"
        ]
    );
}

#[tokio::test]
async fn cyclic_stream_merges_state_and_meters() {
    let r = rig(true, T).await;
    let mut c = Client::panel(r.server.control_addr().await).await;
    let f = c.next(T).await.unwrap();
    assert_eq!(f["type"], "cyclic");
    assert_eq!(f["protocol_version"], 1);
    assert_eq!(
        f["header"],
        json!({"cmd": 115, "seq": 320, "ext2": 0x3fff_ffffu32, "ext3": 0})
    );
    let idle: Value = serde_json::from_str(samples::CYCLIC_STATE_IDLE).unwrap();
    // Same keys, in the same order, as the real server's merged envelope.
    let want: Vec<&String> = idle["contents"].as_object().unwrap().keys().collect();
    let got: Vec<&String> = f["contents"].as_object().unwrap().keys().collect();
    assert_eq!(got, want);
    for (k, v) in idle["contents"].as_object().unwrap() {
        if k != "afx_meters" {
            assert_eq!(&f["contents"][k], v, "field {k}");
        }
    }
    let meters = f["contents"]["afx_meters"]["data"].as_array().unwrap();
    assert_eq!(meters.len(), 304);
    assert_eq!(meters[1], 3);
    // ~33 ms cadence: several frames in 300 ms.
    let mut n = 0;
    let t0 = tokio::time::Instant::now();
    while t0.elapsed() < Duration::from_millis(300) {
        if c.next(Duration::from_millis(100)).await.is_some() {
            n += 1;
        }
    }
    assert!((5..=12).contains(&n), "{n} cyclic frames in 300 ms");
}

#[tokio::test]
async fn reads_correlate_by_ext2_ext3_and_unknown_gets_fail() {
    let r = rig(true, T).await;
    let mut c = Client::panel(r.server.control_addr().await).await;
    // Back-to-back, like patchbay's concurrent requests.
    c.call("get_routing", json!([]), json!({"ext3": 6})).await;
    c.call("get_mixer", json!([]), json!({"ext3": 2})).await;
    let a = c.next_non_cyclic(T).await.unwrap();
    let b = c.next_non_cyclic(T).await.unwrap();
    assert_eq!((key(&a), key(&b)), ((3, 6), (4, 2)));
    assert_eq!(a["type"], "single");
    assert_eq!(a["header"]["cmd"], 0x75);
    assert_eq!(a["contents"]["bank_idx"], 6);
    let captured: Value = serde_json::from_str(samples::GET_ROUTING_REPLIES).unwrap();
    assert_eq!(a["contents"]["bank_configs"], captured["banks"]["6"]);
    assert_eq!(b["contents"].as_array().unwrap().len(), 33);
    assert_eq!(
        b["contents"][1],
        json!({"level": 0, "pan": 32, "mute": 0, "solo": 0, "send": 96})
    );
    // AFX reads with a parameter (0x74 + payload) are reads too.
    c.call("get_neve_1073_conf", json!([3]), json!({})).await;
    let n = c.next_non_cyclic(T).await.unwrap();
    assert_eq!(key(&n), (7, 7));
    assert_eq!(n["contents"].as_array().unwrap().len(), 1);
    // Unknown get: header-less FAIL.
    c.call("get_bogus", json!([]), json!({})).await;
    let f = c.next_non_cyclic(T).await.unwrap();
    assert_eq!(f["COMMAND_STATUS"], "FAIL");
    assert!(f.get("header").is_none());
    // Driver-latency get is answered locally (the macOS daemon's job).
    c.call("get_tb_latency", json!([]), json!({})).await;
    let l = c.next_non_cyclic(T).await.unwrap();
    assert_eq!(l["header"]["cmd"], 0xe3);
    assert_eq!(l["contents"]["mode"], 0);
    let written = r.fake.lock().unwrap().written.clone();
    assert!(
        written.iter().all(|w| w[0] == 0x74),
        "only gets reached the device"
    );
}

#[tokio::test]
async fn timeouts_fail_and_the_next_read_still_works() {
    let r = rig(true, Duration::from_millis(300)).await;
    let mut c = Client::panel(r.server.control_addr().await).await;
    r.fake.lock().unwrap().silent.insert(4);
    c.call("get_mixer", json!([]), json!({"ext3": 0})).await;
    let f = c.next_non_cyclic(T).await.unwrap();
    assert_eq!(f["COMMAND_STATUS"], "FAIL");
    assert!(f["error"].as_str().unwrap().contains("no reply"), "{f}");
    c.call("get_routing", json!([]), json!({"ext3": 0})).await;
    assert_eq!(key(&c.next_non_cyclic(T).await.unwrap()), (3, 0));
}

#[tokio::test]
async fn segmented_replies_are_reassembled() {
    let r = rig(true, T).await;
    let mut c = Client::panel(r.server.control_addr().await).await;
    let req = samples::galaxy32_factory()
        .request("get_afx_order")
        .unwrap()
        .clone();
    assert_eq!(req.returns.as_ref().unwrap().size(), 512);
    let body: Vec<u8> = (0..512u32).map(|i| (i % 7) as u8).collect();
    r.fake.lock().unwrap().replies.insert((req.ext2, 0), body);
    c.call("get_afx_order", json!([]), json!({})).await;
    let v = c.next_non_cyclic(T).await.unwrap();
    assert_eq!(v["type"], "single", "{v}");
    let flat = v["contents"].to_string();
    assert!(flat.len() > 1000, "decoded all 512 bytes");
}

#[tokio::test]
async fn read_only_refuses_every_write() {
    let r = rig(true, T).await;
    let mut c = Client::panel(r.server.control_addr().await).await;
    for (m, args, kw) in [
        (
            "set_mixer",
            json!([0, 2]),
            json!({"sender": 2, "level": 6, "pan": 62, "mute": 1, "solo": 0, "send": 96}),
        ),
        ("set_routing", json!([6, [[1, 0], [1, 1]]]), json!({})),
        ("set_samp_rate", json!([4]), json!({})),
        ("clear_update_flag", json!([]), json!({})),
        ("restart_boot", json!([]), json!({})),
    ] {
        c.call(m, args, kw).await;
        let e = c.next_non_cyclic(T).await.unwrap();
        assert_eq!(e["type"], "error", "{m}: {e}");
    }
    // A 0x74 that is really a licensing write.
    c.call("get_cmd_set_assignment", json!([0, []]), json!({}))
        .await;
    let e = c.next_non_cyclic(T).await.unwrap();
    assert_eq!(e["COMMAND_STATUS"], "FAIL");
    assert!(e["error"].as_str().unwrap().contains("read-only"), "{e}");
    let s = r.fake.lock().unwrap();
    assert!(
        s.written.iter().all(|w| w[0] == 0x74 && w.len() == 16),
        "nothing but bare gets reached the device"
    );
    assert!(
        s.refused.is_empty(),
        "the engine stopped them before the backend"
    );
}

#[tokio::test]
async fn backend_guard_blocks_writes_even_if_the_engine_did_not() {
    let backend = FakeBackend::galaxy32().read_only(true);
    let state = Arc::clone(&backend.state);
    let link = Box::new(backend).start().unwrap();
    link.to_device
        .send(vec![
            0x70, 0, 0, 0, 0x13, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x48, 1, 1,
        ])
        .await
        .unwrap();
    link.to_device
        .send(vec![0x74, 0, 0, 0, 0x10, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0])
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let s = state.lock().unwrap();
    assert_eq!(s.refused.len(), 1);
    assert_eq!(s.written.len(), 1);
    assert_eq!(s.written[0][0], 0x74);
}

#[tokio::test]
async fn writes_reach_the_device_and_notify_other_clients() {
    let r = rig(false, T).await;
    let addr = r.server.control_addr().await;
    let mut a = Client::panel(addr).await;
    let mut b = Client::panel(addr).await;
    let kw = json!({"sender": 2, "level": 6, "pan": 62, "mute": 1, "solo": 0, "send": 96});
    a.call("set_mixer", json!([0, 2]), kw.clone()).await;
    let n = b.next_non_cyclic(T).await.unwrap();
    assert_eq!(n["type"], "notification");
    assert_eq!(n["contents"], json!(["set_mixer", [0, 2], kw]));
    // The sender gets no notification and no reply for a set.
    a.call("get_mixer", json!([]), json!({"ext3": 0})).await;
    let m = a.next_non_cyclic(T).await.unwrap();
    assert_eq!(m["type"], "single");
    assert_eq!(
        m["contents"][2],
        json!({"level": 6, "pan": 62, "mute": 1, "solo": 0, "send": 96})
    );
    let s = r.fake.lock().unwrap();
    let set: Vec<String> = s
        .written
        .iter()
        .filter(|w| w[0] == 0x70)
        .map(|w| w.iter().map(|b| format!("{b:02x}")).collect())
        .collect();
    assert_eq!(set, ["70000000170000000000000000000000d4050002067e60"]);
}

#[tokio::test]
async fn send_notification_relays_and_admin_reports_status() {
    let r = rig(true, T).await;
    let addr = r.server.control_addr().await;
    let mut a = Client::panel(addr).await;
    let mut b = Client::panel(addr).await;
    a.call(
        "send_notification",
        json!([]),
        json!({"contents": {"hello": 1}}),
    )
    .await;
    let n = b.next_non_cyclic(T).await.unwrap();
    assert_eq!(
        n,
        json!({"type": "notification", "protocol_version": 1, "contents": {"hello": 1}})
    );

    let mut admin = Client::connect(r.server.admin_addr()).await;
    let s = admin.next(T).await.unwrap();
    assert_eq!(s["type"], "notification");
    assert_eq!(s["state"], "running");
    let text = s["contents"].as_str().unwrap();
    assert!(text.contains("Galaxy32 with SN:4202524000109"), "{text}");
    assert!(text.contains("Accepts remote connections"), "{text}");
    admin
        .call("get_accept_remote_connections", json!([]), json!({}))
        .await;
    loop {
        let v = admin.next(T).await.unwrap();
        if v["type"] == "result" {
            assert_eq!(v["contents"], true);
            break;
        }
    }
}

#[tokio::test]
async fn deny_list_answers_wedge_gets_locally_and_breaker_trips() {
    use antelope_manager_server::guard::{Guard, GuardConfig};
    let guard = Arc::new(
        Guard::new(
            GuardConfig {
                deny_gets: vec![(4, 7)],
                trip_after: 2,
            },
            None,
        )
        .unwrap(),
    );
    let r = rig_guarded(true, Duration::from_millis(200), Some(Arc::clone(&guard))).await;
    let mut c = Client::panel(r.server.control_addr().await).await;
    // get_preamps_links is ext2 11 / ext3 0; get_mixer_links with an ext3 0
    // override is the same selector.
    for (m, kw) in [
        ("get_preamps_links", json!({})),
        ("get_mixer_links", json!({"ext3": 0})),
        ("get_mixer", json!({"ext3": 7})),
    ] {
        c.call(m, json!([]), kw).await;
        let e = c.next_non_cyclic(T).await.unwrap();
        assert_eq!(e["type"], "single", "{m}: {e}");
    }
    {
        let s = r.fake.lock().unwrap();
        assert!(
            !s.written.iter().any(|w| w[0] == 0x74
                && ((w[8] == 11 && w[12] == 0) || (w[8] == 4 && w[12] == 7))),
            "no denied get reached the device"
        );
    }
    // The device stops answering mixer gets: two timeouts trip the breaker,
    // and then even a healthy selector is no longer forwarded.
    r.fake.lock().unwrap().silent.insert(4);
    for _ in 0..2 {
        c.call("get_mixer", json!([]), json!({"ext3": 0})).await;
        let f = c.next_non_cyclic(T).await.unwrap();
        assert!(f["error"].as_str().unwrap().contains("no reply"), "{f}");
    }
    assert!(guard.tripped());
    let before = r.fake.lock().unwrap().written.len();
    c.call("get_routing", json!([]), json!({"ext3": 0})).await;
    let f = c.next_non_cyclic(T).await.unwrap();
    assert!(f["error"].as_str().unwrap().contains("circuit breaker"), "{f}");
    assert_eq!(r.fake.lock().unwrap().written.len(), before);
}

#[tokio::test]
async fn status_reply_with_bit31_ext2_fails_fast() {
    let r = rig(true, Duration::from_secs(3)).await;
    let mut c = Client::panel(r.server.control_addr().await).await;
    r.fake.lock().unwrap().unsupported.insert(19);
    let t0 = std::time::Instant::now();
    c.call("get_daw_mode", json!([]), json!({})).await;
    let f = c.next_non_cyclic(T).await.unwrap();
    assert_eq!(f["COMMAND_STATUS"], "FAIL", "{f}");
    assert!(f["error"].as_str().unwrap().contains("status reply"), "{f}");
    assert!(t0.elapsed() < Duration::from_secs(1), "no 3 s timeout");
}
