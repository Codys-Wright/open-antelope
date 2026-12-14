//! Reports: the code-10 payload. A 16-byte LE header
//! `{report_id, length, ext2, ext3}` and the contents.
//!
//! - `set_*` (id 0x70): a `{payload_id:6, nparams:2}` byte, an `nbytes`
//!   byte when the data is 4 bytes or more, then the bit-packed fields.
//! - `get_*` (id 0x74): header only (`ext2` selects, `ext3` indexes), or
//!   a few parameter bytes for the AFX `get_*_conf` family.
//! - replies (0x75 to a 0x74, id+1 in general) are decoded with the schema's
//!   `returns` layout.
//!
//! See notes/2026-12-14_device-protocol.md §2.

use std::collections::{BTreeSet, HashMap};

use serde_json::{json, Map, Value};
use thiserror::Error;

use super::layout::{self, EncodeError, LayoutError, Struct, Type};

pub const HEADER_LEN: usize = 16;
pub const ID_SET: u32 = 0x70;
pub const ID_GET: u32 = 0x74;
pub const ID_DEBUG_TEXT: u32 = 211;
pub const ID_CONTROLLER_EVENT: u32 = 257;
/// Ids the macOS driver daemon answers itself (latency settings). They never
/// reach the device.
pub const DAEMON_LOCAL_IDS: [u32; 3] = [0xe0, 0xe2, 0xe3];
/// Reply ids the server recognises besides every request id + 1.
pub const EXTRA_REPLY_IDS: [u32; 6] = [19, 22, 97, 257, 259, 255];

/// The 16-byte report header. `length` is the field the JSON calls `seq`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub id: u32,
    pub length: u32,
    pub ext2: u32,
    pub ext3: u32,
}

impl Header {
    pub fn parse(report: &[u8]) -> Option<Header> {
        if report.len() < HEADER_LEN {
            return None;
        }
        let w = |i: usize| u32::from_le_bytes(report[i * 4..i * 4 + 4].try_into().unwrap());
        Some(Header {
            id: w(0),
            length: w(1),
            ext2: w(2),
            ext3: w(3),
        })
    }

    pub fn to_bytes(self) -> [u8; HEADER_LEN] {
        let mut b = [0u8; HEADER_LEN];
        for (i, w) in [self.id, self.length, self.ext2, self.ext3]
            .into_iter()
            .enumerate()
        {
            b[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        b
    }

    /// `{"cmd","seq","ext2","ext3"}` as the JSON envelopes carry it.
    pub fn to_json(self) -> Value {
        json!({"cmd": self.id, "seq": self.length, "ext2": self.ext2, "ext3": self.ext3})
    }

    /// Bit 31: a status/error reply from the firmware.
    pub fn is_status_reply(self) -> bool {
        self.id & 0x8000_0000 != 0
    }
}

#[derive(Debug, Error)]
pub enum ReportError {
    #[error("unknown request `{0}`")]
    UnknownRequest(String),
    #[error("{name}: {err}")]
    Layout { name: String, err: LayoutError },
    #[error("{name}: {err}")]
    Encode { name: String, err: EncodeError },
    #[error("bad request definition `{0}`")]
    BadDefinition(String),
    #[error("bad report format: {0}")]
    BadFormat(String),
}

/// One schema entry (`{"header": {...}, "params"?: {...}, "returns"?: {...}}`).
#[derive(Debug, Clone)]
pub struct Request {
    pub name: String,
    pub report_id: u32,
    pub ext2: u32,
    pub ext3: u32,
    pub payload_id: Option<u8>,
    pub params: Option<Struct>,
    pub returns: Option<Type>,
    pub auto_notify: bool,
}

fn header_word(v: Option<&Value>) -> Option<u32> {
    match v? {
        Value::Number(n) => n.as_u64().map(|n| n as u32),
        Value::String(s) => parse_int(s),
        _ => None,
    }
}

/// Python `int(s, 0)`.
pub fn parse_int(s: &str) -> Option<u32> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(h, 16).ok()
    } else {
        s.parse().ok()
    }
}

impl Request {
    pub fn from_spec(name: &str, spec: &Value) -> Result<Request, ReportError> {
        let bad = || ReportError::BadDefinition(name.to_owned());
        let hdr = spec.get("header").ok_or_else(bad)?;
        let report_id = header_word(hdr.get("report_id")).ok_or_else(bad)?;
        let lerr = |err| ReportError::Layout {
            name: name.to_owned(),
            err,
        };
        let (payload_id, params) = match spec.get("params") {
            Some(p) if p.is_object() => (
                p.get("payload_id").and_then(Value::as_u64).map(|v| v as u8),
                Some(Struct::layout(p.get("fields").ok_or_else(bad)?).map_err(lerr)?),
            ),
            _ => (None, None),
        };
        let returns = match spec.get("returns") {
            Some(r) if r.is_object() => Some(Type::parse(r).map_err(lerr)?),
            _ => None,
        };
        Ok(Request {
            name: name.to_owned(),
            report_id,
            ext2: header_word(hdr.get("ext2")).unwrap_or(0),
            ext3: header_word(hdr.get("ext3")).unwrap_or(0),
            payload_id,
            params,
            returns,
            auto_notify: spec
                .get("auto_send_notification")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    pub fn expects_reply(&self) -> bool {
        self.returns.is_some()
    }

    /// A pure read: a 0x74 `get_*` that is not one of the licensing or
    /// upload commands that ride on 0x74 (`get_cmd_*`, `get_set_*`,
    /// `get_upload_result`). This is the only thing `--read-only` lets
    /// through to the device.
    pub fn is_pure_read(&self) -> bool {
        self.report_id == ID_GET
            && self.name.starts_with("get_")
            && !self.name.starts_with("get_cmd_")
            && !self.name.starts_with("get_set_")
            && self.name != "get_upload_result"
    }

    /// `{payload_id:6, nparams:2}` (+ `nbytes`) for `data_len` field bytes.
    fn prefix(&self, data_len: usize) -> Vec<u8> {
        match self.payload_id {
            None => Vec::new(),
            Some(pid) if data_len < 4 => {
                vec![(pid & 0x3f) | ((((data_len as i64) - 1) & 3) as u8) << 6]
            }
            Some(pid) => vec![(pid & 0x3f) | 3 << 6, data_len as u8],
        }
    }

    /// Build the report the server writes. Like Antelope's
    /// `Payload._compose_kwargs`: fields with a default take the kwarg or
    /// the default; the others take the kwarg of the same name or the next
    /// positional argument. Unknown kwargs (`sender`, `return_headers`) are
    /// ignored; `ext2` / `ext3` kwargs override the header words.
    pub fn encode(
        &self,
        args: &[Value],
        kwargs: &Map<String, Value>,
    ) -> Result<Vec<u8>, ReportError> {
        let mut body = Vec::new();
        if let Some(st) = &self.params {
            let mut values = Map::new();
            let mut positional = args.iter();
            for slot in &st.fields {
                let v = if let Some(d) = &slot.default {
                    kwargs.get(&slot.name).cloned().unwrap_or_else(|| d.clone())
                } else if let Some(v) = kwargs.get(&slot.name) {
                    v.clone()
                } else {
                    positional
                        .next()
                        .cloned()
                        .ok_or_else(|| ReportError::Encode {
                            name: self.name.clone(),
                            err: EncodeError::Missing(slot.name.clone()),
                        })?
                };
                values.insert(slot.name.clone(), v);
            }
            let data = layout::encode_fields(st, &values).map_err(|err| ReportError::Encode {
                name: self.name.clone(),
                err,
            })?;
            body = self.prefix(data.len());
            body.extend_from_slice(&data);
        }
        let word = |k: &str, dflt: u32| {
            kwargs
                .get(k)
                .and_then(Value::as_u64)
                .map(|v| v as u32)
                .unwrap_or(dflt)
        };
        let header = Header {
            id: self.report_id,
            length: (HEADER_LEN + body.len()) as u32,
            ext2: word("ext2", self.ext2),
            ext3: word("ext3", self.ext3),
        };
        let mut out = header.to_bytes().to_vec();
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// Antelope's reply rule (`_sanitize_response`, app mode): bit 31
    /// clear, `cmd == report_id + 1` (or 0xff), `ext2` echoed.
    pub fn matches_reply(&self, sent: &Header, reply: &Header) -> bool {
        !reply.is_status_reply()
            && (reply.id == 0xff || reply.id == self.report_id.wrapping_add(1))
            && reply.ext2 == sent.ext2
    }

    /// Decode a reply's contents. `None` when the reply is shorter than the
    /// layout (Antelope's `process_response` refuses those too).
    pub fn decode_reply(&self, reply: &[u8]) -> Option<Value> {
        let ty = self.returns.as_ref()?;
        if reply.len() < HEADER_LEN + ty.size() {
            return None;
        }
        Some(layout::decode(ty, reply, HEADER_LEN))
    }
}

/// The built-in app-mode requests the server has before any client format
/// (Antelope's `_variable_size_app_requests`), minus the firmware-upload,
/// boot and licensing-write entries a Linux server must never send.
pub const BUILTIN_APP_REQUESTS: &str = r#"{
  "get_firmware": {"header": {"report_id": "0x74", "ext2": 0, "ext3": 0},
    "returns": {"fields": [["major_ver", "ubyte"], ["minor_ver", "ubyte"], ["unused", "ubyte*6"], ["ascii_version", "ubyte*40"]]}},
  "get_compatibility_passport": {"header": {"report_id": "0x74", "ext2": 0, "ext3": 1},
    "returns": {"fields": [["device_name", "char * 20"], ["serial_number", "char * 16"], ["hardware_version", "char * 8"]]}},
  "get_passport": {"header": {"report_id": "0x74", "ext2": 1, "ext3": 0},
    "returns": {"fields": [["device_name", "char * 20"], ["serial_number", "char * 16"], ["hardware_version", "char * 8"]]}},
  "get_registration": {"header": {"report_id": "0x74", "ext2": 2, "ext3": 0},
    "returns": {"fields": [["registered", "ubyte"]]}},
  "get_assignment_status": {"header": {"report_id": "0x74", "ext2": 17, "ext3": 0},
    "returns": {"fields": [["status", "uint8"]]}},
  "get_feature_mask": {"header": {"report_id": "0x74", "ext2": 17, "ext3": 1},
    "returns": {"fields": [["payload", "uint8 * 200"]]}},
  "set_power": {"header": {"report_id": "0x70", "ext2": 0, "ext3": 0},
    "params": {"payload_id": 1, "fields": [["power", "ubyte"]]}},
  "clear_update_flag": {"header": {"report_id": "0x76", "ext2": 0, "ext3": 0},
    "params": {"payload_id": 0, "fields": []}},
  "set_config_feature": {"header": {"report_id": "0x70", "ext2": 0, "ext3": 0},
    "params": {"payload_id": 23, "fields": [["feature", "ubyte"], ["status", "ubyte"]]}}
}"#;

/// Request names that are never forwarded, whatever the client format says
/// (bootloader / firmware upload / self test).
pub const NEVER_FORWARD: &[&str] = &[
    "restart_boot",
    "restart_app",
    "get_upload_result",
    "set_self_test_start",
];

/// The report factory: request table (built-ins + client format) and the
/// cyclic layouts. Mirrors Antelope's `ReportFactory`.
#[derive(Debug, Clone)]
pub struct Factory {
    requests: HashMap<String, Request>,
    /// Cyclic layouts in the order the client declared them.
    cyclic: Vec<(u32, Struct)>,
    reply_ids: BTreeSet<u32>,
    initialized: bool,
    authoritative: bool,
    version: i64,
}

impl Default for Factory {
    fn default() -> Self {
        Self::new()
    }
}

impl Factory {
    pub fn new() -> Factory {
        let builtins: Value =
            serde_json::from_str(BUILTIN_APP_REQUESTS).expect("builtin table is JSON");
        let mut f = Factory {
            requests: HashMap::new(),
            cyclic: Vec::new(),
            reply_ids: BTreeSet::new(),
            initialized: false,
            authoritative: false,
            version: 0,
        };
        f.merge_requests(builtins.as_object().unwrap())
            .expect("builtin table lays out");
        f
    }

    fn merge_requests(&mut self, reqs: &Map<String, Value>) -> Result<(), ReportError> {
        let mut parsed = Vec::with_capacity(reqs.len());
        for (name, spec) in reqs {
            if spec.get("header").is_none() {
                continue;
            }
            parsed.push(Request::from_spec(name, spec)?);
        }
        for r in parsed {
            self.requests.insert(r.name.clone(), r);
        }
        self.reply_ids = self
            .requests
            .values()
            .map(|r| r.report_id.wrapping_add(1))
            .chain(EXTRA_REPLY_IDS)
            .collect();
        Ok(())
    }

    /// Antelope's acceptance rule: the first format; an authoritative one
    /// over a non-authoritative one; a higher version of an authoritative one.
    fn must_take(&self, fmt: &Value) -> bool {
        let au = fmt
            .get("authorative")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let ver = fmt.get("version").and_then(Value::as_i64).unwrap_or(0);
        if !self.initialized {
            return true;
        }
        au && (!self.authoritative || ver > self.version)
    }

    /// `initialize_format`. Returns whether the format was taken.
    pub fn initialize_format(&mut self, fmt: &Value) -> Result<bool, ReportError> {
        if !self.must_take(fmt) {
            return Ok(false);
        }
        let reqs = fmt
            .get("requests")
            .and_then(Value::as_object)
            .ok_or_else(|| ReportError::BadFormat("no `requests`".into()))?;
        let mut cyclic = Vec::new();
        if let Some(c) = fmt
            .get("cyclic_reports")
            .and_then(Value::as_object)
            .filter(|c| !c.is_empty())
        {
            for (k, layout) in c {
                let id =
                    parse_int(k).ok_or_else(|| ReportError::BadFormat(format!("cyclic id {k}")))?;
                let st = Struct::layout(layout).map_err(|err| ReportError::Layout {
                    name: k.clone(),
                    err,
                })?;
                cyclic.push((id, st));
            }
        } else if let Some(layout) = fmt.get("cyclic_report") {
            let st = Struct::layout(layout).map_err(|err| ReportError::Layout {
                name: "cyclic_report".into(),
                err,
            })?;
            cyclic.push((0x73, st));
        }
        self.merge_requests(reqs)?;
        for (id, st) in cyclic {
            match self.cyclic.iter_mut().find(|(i, _)| *i == id) {
                Some(slot) => slot.1 = st,
                None => self.cyclic.push((id, st)),
            }
        }
        self.initialized = true;
        self.authoritative |= fmt
            .get("authorative")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.version = self
            .version
            .max(fmt.get("version").and_then(Value::as_i64).unwrap_or(0));
        Ok(true)
    }

    /// `update_format`: merge extra request definitions.
    pub fn update_format(&mut self, reqs: &Value) -> Result<(), ReportError> {
        let reqs = reqs
            .as_object()
            .ok_or_else(|| ReportError::BadFormat("not an object".into()))?;
        self.merge_requests(reqs)
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub fn version(&self) -> i64 {
        self.version
    }

    pub fn request(&self, name: &str) -> Option<&Request> {
        self.requests.get(name)
    }

    pub fn requests(&self) -> impl Iterator<Item = &Request> {
        self.requests.values()
    }

    pub fn is_known_reply_id(&self, id: u32) -> bool {
        self.reply_ids.contains(&id)
    }

    pub fn cyclic_layout(&self, id: u32) -> Option<&Struct> {
        self.cyclic.iter().find(|(i, _)| *i == id).map(|(_, s)| s)
    }

    pub fn cyclic_ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.cyclic.iter().map(|(i, _)| *i)
    }

    /// Decode one cyclic report into `(header, contents)`. The body is
    /// zero-padded or truncated to the layout (ctypes `memmove(min(...))`).
    pub fn decode_cyclic(&self, report: &[u8]) -> Option<(Header, Map<String, Value>)> {
        let h = Header::parse(report)?;
        let st = self.cyclic_layout(h.id)?;
        Some((h, layout::decode_struct(st, report, HEADER_LEN)))
    }

    /// How Antelope's `HWDevice.on_received_data` routes one de-segmented
    /// device report.
    pub fn classify(&self, report: &[u8]) -> Route {
        let Some(h) = Header::parse(report) else {
            return Route::Drop;
        };
        if report.iter().all(|&b| b == 0) {
            return Route::Drop;
        }
        if h.is_status_reply() {
            return Route::Reply;
        }
        if self.is_known_reply_id(h.id) {
            return if h.id == ID_CONTROLLER_EVENT {
                Route::ControllerEvent
            } else {
                Route::Reply
            };
        }
        if h.id == ID_DEBUG_TEXT {
            return Route::DebugText;
        }
        if !self.initialized {
            return Route::Drop;
        }
        if self.cyclic_layout(h.id).is_some() {
            Route::Cyclic
        } else {
            Route::Unknown
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Drop,
    Reply,
    ControllerEvent,
    DebugText,
    Cyclic,
    Unknown,
}

/// `{"type": ty, "protocol_version": 1, "header": ..., "contents": ...}`.
pub fn envelope(ty: &str, header: Header, contents: Value) -> Value {
    json!({"type": ty, "protocol_version": 1, "header": header.to_json(), "contents": contents})
}

/// Controller events (id 257): `<IIII` header, then counted lists of
/// presses `{id u16, elapsed u16}`, releases, rotaries `{id u16, delta i8,
/// elapsed u16}`. `None` when nothing is in it.
pub fn decode_controller_event(report: &[u8]) -> Option<Value> {
    let h = Header::parse(report)?;
    let mut i = HEADER_LEN;
    let byte = |i: usize| report.get(i).copied();
    let u16_at = |i: usize| Some(u16::from_le_bytes([byte(i)?, byte(i + 1)?]));
    let mut contents = Map::new();
    for (key, rotary) in [("press", false), ("release", false), ("rotary", true)] {
        let n = byte(i)? as usize;
        i += 1;
        let mut list = Vec::with_capacity(n);
        for _ in 0..n {
            if rotary {
                list.push(json!({"id": u16_at(i)?, "delta": byte(i + 2)? as i8, "elapsed": u16_at(i + 3)?}));
                i += 5;
            } else {
                list.push(json!({"id": u16_at(i)?, "elapsed": u16_at(i + 2)?}));
                i += 4;
            }
        }
        if !list.is_empty() {
            contents.insert(key.to_owned(), Value::Array(list));
        }
    }
    if contents.is_empty() {
        return None;
    }
    Some(envelope("controller_event", h, Value::Object(contents)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn galaxy_factory() -> Factory {
        let init: Value = serde_json::from_str(include_str!(
            "../../../notes/samples/client_initialize_format.json"
        ))
        .unwrap();
        let mut f = Factory::new();
        assert!(f.initialize_format(&init[1][0]).unwrap());
        f
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    fn enc(f: &Factory, name: &str, args: Value, kwargs: Value) -> String {
        let r = f.request(name).unwrap();
        hex(&r
            .encode(args.as_array().unwrap(), kwargs.as_object().unwrap())
            .unwrap())
    }

    /// The worked examples of notes/2026-12-14_device-protocol.md §4
    /// (bytes produced by Antelope's own reports.pyc).
    #[test]
    fn notes_worked_examples() {
        let f = galaxy_factory();
        assert_eq!(
            enc(&f, "set_mixer", json!([0, 1, 2, 3, 0, 0, 4]), json!({})),
            "70000000170000000000000000000000d4050001020304"
        );
        assert_eq!(
            enc(
                &f,
                "set_mixer",
                json!([0, 2]),
                json!({"sender": 2, "level": 6, "pan": 62, "mute": 1, "solo": 0, "send": 96})
            ),
            "70000000170000000000000000000000d4050002067e60"
        );
        assert_eq!(
            enc(&f, "set_volume", json!([0, 300]), json!({})),
            "7000000014000000000000000000000087002c01"
        );
        assert_eq!(
            enc(&f, "set_mute", json!([1, 1]), json!({})),
            "70000000130000000000000000000000480101"
        );
        assert_eq!(
            enc(&f, "set_samp_rate", json!([4]), json!({})),
            "700000001200000000000000000000000304"
        );
        let mut pairs = vec![json!([1, 0]), json!([1, 1])];
        pairs.extend((2..32).map(|i| json!([3, i])));
        let want: String = "70000000530000000000000000000000d34106".to_owned()
            + &pairs
                .iter()
                .map(|p| {
                    format!(
                        "{:02x}{:02x}",
                        p[0].as_u64().unwrap(),
                        p[1].as_u64().unwrap()
                    )
                })
                .collect::<String>();
        assert_eq!(enc(&f, "set_routing", json!([6, pairs]), json!({})), want);
        assert_eq!(
            enc(&f, "get_routing", json!([]), json!({"ext3": 2})),
            "74000000100000000300000002000000"
        );
        assert_eq!(
            enc(&f, "get_mixer", json!([]), json!({})),
            "74000000100000000400000000000000"
        );
        assert_eq!(
            enc(&f, "get_mixer", json!([]), json!({"ext3": 1})),
            "74000000100000000400000001000000"
        );
    }

    #[test]
    fn builtin_handshake_requests() {
        let f = Factory::new();
        assert_eq!(
            enc(&f, "get_passport", json!([]), json!({})),
            "74000000100000000100000000000000"
        );
        assert_eq!(
            enc(&f, "get_firmware", json!([]), json!({})),
            "74000000100000000000000000000000"
        );
        assert!(!f.is_initialized());
    }

    #[test]
    fn read_only_classification() {
        let f = galaxy_factory();
        for n in [
            "get_routing",
            "get_mixer",
            "get_neve_1073_conf",
            "get_afx_strip_order",
            "get_passport",
        ] {
            assert!(f.request(n).unwrap().is_pure_read(), "{n}");
        }
        for n in [
            "set_mixer",
            "set_routing",
            "get_cmd_set_assignment",
            "clear_update_flag",
            "set_tb_latency",
            "get_tb_latency",
        ] {
            assert!(!f.request(n).unwrap().is_pure_read(), "{n}");
        }
    }

    #[test]
    fn reply_matching_and_decode() {
        let f = galaxy_factory();
        let r = f.request("get_routing").unwrap();
        let sent = Header::parse(
            &r.encode(&[], json!({"ext3": 2}).as_object().unwrap())
                .unwrap(),
        )
        .unwrap();
        let mut reply = Header {
            id: 0x75,
            length: 0x140,
            ext2: 3,
            ext3: 2,
        }
        .to_bytes()
        .to_vec();
        reply.resize(0x140, 0);
        reply[16] = 2;
        reply[17] = 15;
        reply[18] = 1;
        let h = Header::parse(&reply).unwrap();
        assert!(r.matches_reply(&sent, &h));
        assert!(!r.matches_reply(&sent, &Header { ext2: 4, ..h }));
        assert!(!r.matches_reply(
            &sent,
            &Header {
                id: 0x8000_0075,
                ..h
            }
        ));
        assert!(r.matches_reply(&sent, &Header { id: 0xff, ..h }));
        let v = r.decode_reply(&reply).unwrap();
        assert_eq!(v["bank_idx"], json!(2));
        assert_eq!(
            v["bank_configs"][0],
            json!({"in_periph_id": 15, "in_chann": 1})
        );
        assert_eq!(v["bank_configs"].as_array().unwrap().len(), 64);
        // Mixer replies are a list of 33 strips.
        let m = f
            .request("get_mixer")
            .unwrap()
            .decode_reply(&reply)
            .unwrap();
        assert_eq!(m.as_array().unwrap().len(), 33);
    }

    #[test]
    fn routes_like_hwdevice() {
        let mut f = Factory::new();
        let mk = |id: u32| {
            let mut r = Header {
                id,
                length: 0x140,
                ext2: 0,
                ext3: 0,
            }
            .to_bytes()
            .to_vec();
            r.resize(0x140, 0);
            r
        };
        assert_eq!(f.classify(&mk(0x75)), Route::Reply);
        assert_eq!(
            f.classify(&mk(0x73)),
            Route::Drop,
            "cyclic dropped before a format"
        );
        assert_eq!(f.classify(&[0u8; 32]), Route::Drop);
        let init: Value = serde_json::from_str(include_str!(
            "../../../notes/samples/client_initialize_format.json"
        ))
        .unwrap();
        f.initialize_format(&init[1][0]).unwrap();
        assert_eq!(f.classify(&mk(0x73)), Route::Cyclic);
        assert_eq!(f.classify(&mk(0x83)), Route::Cyclic);
        assert_eq!(f.classify(&mk(0x71)), Route::Reply);
        assert_eq!(f.classify(&mk(0x8000_0075)), Route::Reply);
        assert_eq!(f.classify(&mk(257)), Route::ControllerEvent);
        assert_eq!(f.classify(&mk(211)), Route::DebugText);
        assert_eq!(f.classify(&mk(0x99)), Route::Unknown);
        assert_eq!(f.cyclic_ids().collect::<Vec<_>>(), vec![0x73, 0x83]);
    }

    #[test]
    fn format_acceptance_rule() {
        let mut f = Factory::new();
        let fmt = |au: bool, v: i64| json!({"authorative": au, "version": v, "requests": {}});
        assert!(f.initialize_format(&fmt(false, 5)).unwrap());
        assert!(!f.initialize_format(&fmt(false, 9)).unwrap());
        assert!(f.initialize_format(&fmt(true, 1)).unwrap());
        assert!(!f.initialize_format(&fmt(true, 1)).unwrap());
        assert!(f.initialize_format(&fmt(true, 24)).unwrap());
        assert!(!f.initialize_format(&fmt(true, 24)).unwrap());
    }

    #[test]
    fn controller_event_decodes() {
        let mut r = Header {
            id: 257,
            length: 0x140,
            ext2: 0,
            ext3: 0,
        }
        .to_bytes()
        .to_vec();
        r.extend_from_slice(&[1, 5, 0, 10, 0, 0, 1, 7, 0, 0xff, 3, 0]);
        let v = decode_controller_event(&r).unwrap();
        assert_eq!(v["contents"]["press"], json!([{"id": 5, "elapsed": 10}]));
        assert_eq!(
            v["contents"]["rotary"],
            json!([{"id": 7, "delta": -1, "elapsed": 3}])
        );
        assert!(v["contents"].get("release").is_none());
    }
}
