//! A simulated Galaxy 32, for tests and for running clients without the
//! hardware (`--fake`).
//!
//! It answers like the device: `get_*` (0x74) with a 320-byte 0x75 reply
//! echoing ext2/ext3, the passport and firmware, unsolicited 0x73 state and
//! 0x83 AFX meters (wrapped in a 0x1f75 segment, as the real device sends
//! them). Every report written to it is recorded. `set_routing` and
//! `set_mixer` are mirrored into the matching `get_*` replies so a client
//! sees its writes; every other set is only recorded.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::sync::mpsc;

use super::{read_only_allows, DeviceBackend, DeviceLink};
use crate::codec::report::{HEADER_LEN, ID_GET, ID_SET};
use crate::codec::segment::{split, SEGMENT_RECV_ID};
use crate::codec::{layout, Factory, Header};
use crate::samples;

/// Every device report is 0x140 bytes.
pub const REPORT_SIZE: usize = 0x140;

/// The simulated device's state; shared so tests can inspect and steer it.
#[derive(Debug, Default)]
pub struct FakeState {
    /// Every report written to the device, in order.
    pub written: Vec<Vec<u8>>,
    /// Reports the read-only guard refused.
    pub refused: Vec<Vec<u8>>,
    /// Reply bodies (after the header) by `(ext2, ext3)`.
    pub replies: HashMap<(u32, u32), Vec<u8>>,
    /// `ext2` selectors the device never answers.
    pub silent: HashSet<u32>,
    /// `ext2` selectors answered with a status reply (bit 31 set on the id and
    /// `ext2`), as the Galaxy 32 does for `get_daw_mode`.
    pub unsupported: HashSet<u32>,
    /// Raw 0x73 body.
    pub cyclic_73: Vec<u8>,
    /// Raw 0x83 body.
    pub meters_83: Vec<u8>,
}

pub struct FakeBackend {
    pub state: Arc<Mutex<FakeState>>,
    pub cyclic_period: Duration,
    pub read_only: bool,
    factory: Factory,
}

fn body(bytes: Vec<u8>) -> Vec<u8> {
    let mut b = bytes;
    b.resize(REPORT_SIZE - HEADER_LEN, 0);
    b
}

fn encode_returns(f: &Factory, name: &str, v: &Value) -> Vec<u8> {
    let ty = f
        .request(name)
        .and_then(|r| r.returns.as_ref())
        .expect("schema has the request");
    let mut buf = vec![0u8; ty.size().max(REPORT_SIZE - HEADER_LEN)];
    layout::encode(ty, v, &mut buf, 0, name).expect("fixture encodes");
    buf
}

impl FakeBackend {
    /// A Galaxy 32 seeded from the captured samples: the idle cyclic state,
    /// the 19 routing pages and the AFX instance catalog of the real unit;
    /// four flat mixers and default reverbs.
    pub fn galaxy32() -> FakeBackend {
        let factory = samples::galaxy32_factory();
        let f = &factory;
        let mut st = FakeState::default();

        let passport = json!({"device_name": "Galaxy32", "serial_number": "4202524000109", "hardware_version": "11.4"});
        st.replies
            .insert((1, 0), body(encode_returns(f, "get_passport", &passport)));
        let firmware = json!({"major_ver": 8, "minor_ver": 24});
        st.replies
            .insert((0, 0), body(encode_returns(f, "get_firmware", &firmware)));

        let routing: Value = serde_json::from_str(samples::GET_ROUTING_REPLIES).unwrap();
        for (page, cells) in routing["banks"].as_object().unwrap() {
            let page: u32 = page.parse().unwrap();
            let v = json!({"bank_idx": page, "bank_configs": cells});
            st.replies
                .insert((3, page), body(encode_returns(f, "get_routing", &v)));
        }
        // The reply holds 90 entries; the captured catalog lists type ids 0..=90.
        let catalog: Vec<Value> = routing["type_catalog"]
            .as_array()
            .unwrap()
            .iter()
            .take(90)
            .cloned()
            .collect();
        st.replies.insert(
            (12, 0),
            body(encode_returns(
                f,
                "get_afx_available_instances",
                &Value::Array(catalog),
            )),
        );
        for m in 0..4u32 {
            let strips: Vec<Value> = (0..33)
                .map(|_| json!({"level": 0, "pan": 32, "mute": 0, "solo": 0, "send": 96}))
                .collect();
            st.replies.insert(
                (4, m),
                body(encode_returns(f, "get_mixer", &Value::Array(strips))),
            );
            let reverb = json!({"mixer_id": m, "room_size": 81, "color": 100, "predelay": 0, "density": 100,
                "early_ref_gain": 11, "late_ref_delay": 13, "richness": 24, "reverb_time": 66, "reverb_level": 50, "on": 1});
            st.replies.insert(
                (10, m),
                body(encode_returns(f, "get_reverb_config", &reverb)),
            );
        }

        let cyclic: Value = serde_json::from_str(samples::CYCLIC_STATE_IDLE).unwrap();
        let layout73 = f.cyclic_layout(0x73).unwrap();
        st.cyclic_73 =
            body(layout::encode_fields(layout73, cyclic["contents"].as_object().unwrap()).unwrap());
        st.meters_83 = (0..88u32).map(|i| (i * 3 % 97) as u8).collect();

        FakeBackend {
            state: Arc::new(Mutex::new(st)),
            cyclic_period: Duration::from_millis(100),
            read_only: false,
            factory,
        }
    }

    pub fn read_only(mut self, on: bool) -> Self {
        self.read_only = on;
        self
    }

    pub fn cyclic_period(mut self, p: Duration) -> Self {
        self.cyclic_period = p;
        self
    }
}

fn report(h: Header, body: &[u8]) -> Vec<u8> {
    let mut r = h.to_bytes().to_vec();
    r.extend_from_slice(body);
    r.resize(REPORT_SIZE.max(r.len()), 0);
    r
}

/// Mirror `set_routing` / `set_mixer` into the get replies.
fn mirror_set(f: &Factory, st: &mut FakeState, rep: &[u8]) {
    let Some(&pid_byte) = rep.get(HEADER_LEN) else {
        return;
    };
    let pid = pid_byte & 0x3f;
    let name = match pid {
        19 => "set_routing",
        20 => "set_mixer",
        _ => return,
    };
    let Some(params) = f.request(name).and_then(|r| r.params.as_ref()) else {
        return;
    };
    let skip = if (pid_byte >> 6) == 3 { 2 } else { 1 };
    let v = layout::decode_struct(params, rep, HEADER_LEN + skip);
    let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0) as u32;
    if pid == 19 {
        let page = n("bank_idx");
        let entry = st
            .replies
            .entry((3, page))
            .or_insert_with(|| vec![0; REPORT_SIZE - HEADER_LEN]);
        entry[0] = page as u8;
        for (i, cell) in v["bank_configs"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let a = cell.as_array().unwrap();
            entry[1 + i * 2] = a[0].as_u64().unwrap_or(0) as u8;
            entry[2 + i * 2] = a[1].as_u64().unwrap_or(0) as u8;
        }
    } else {
        let ty = f
            .request("get_mixer")
            .and_then(|r| r.returns.as_ref())
            .unwrap();
        let entry = st
            .replies
            .entry((4, n("mixer_id")))
            .or_insert_with(|| vec![0; REPORT_SIZE - HEADER_LEN]);
        let mut strips = layout::decode(ty, entry, 0);
        let ch = n("channel") as usize;
        if let Some(strip) = strips.as_array_mut().and_then(|a| a.get_mut(ch)) {
            let mut s = Map::new();
            for k in ["level", "pan", "mute", "solo", "send"] {
                s.insert(k.into(), v[k].clone());
            }
            *strip = Value::Object(s);
            layout::encode(ty, &strips, entry, 0, "get_mixer").unwrap();
        }
    }
}

impl DeviceBackend for FakeBackend {
    fn describe(&self) -> String {
        format!(
            "simulated Galaxy 32{}",
            if self.read_only { ", read-only" } else { "" }
        )
    }

    fn connection_type(&self) -> &'static str {
        "Thunderbolt"
    }

    fn start(self: Box<Self>) -> std::io::Result<DeviceLink> {
        let (to_device, mut out_rx) = mpsc::channel::<Vec<u8>>(64);
        let (in_tx, from_device) = mpsc::channel::<Vec<u8>>(1024);
        let FakeBackend {
            state,
            cyclic_period,
            read_only,
            factory,
        } = *self;

        // Unsolicited state + meters.
        let (st2, tx2) = (Arc::clone(&state), in_tx.clone());
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(cyclic_period);
            loop {
                tick.tick().await;
                let (c73, m83) = {
                    let s = st2.lock().unwrap();
                    (s.cyclic_73.clone(), s.meters_83.clone())
                };
                let r73 = report(
                    Header {
                        id: 0x73,
                        length: REPORT_SIZE as u32,
                        ext2: 0x3fff_ffff,
                        ext3: 0,
                    },
                    &c73,
                );
                let mut r83 = Header {
                    id: 0x83,
                    length: 104,
                    ext2: 0,
                    ext3: 0,
                }
                .to_bytes()
                .to_vec();
                r83.extend_from_slice(&m83);
                r83.resize(104, 0);
                let mut seg = split(&r83, REPORT_SIZE, SEGMENT_RECV_ID).remove(0);
                seg[4..8].copy_from_slice(&(REPORT_SIZE as u32).to_le_bytes()); // device writes 0x140 here
                seg.resize(REPORT_SIZE, 0);
                if tx2.send(r73).await.is_err() || tx2.send(seg).await.is_err() {
                    break;
                }
            }
        });

        tokio::spawn(async move {
            while let Some(rep) = out_rx.recv().await {
                let Some(h) = Header::parse(&rep) else {
                    continue;
                };
                let reply = {
                    let mut s = state.lock().unwrap();
                    if read_only && !read_only_allows(&rep) {
                        s.refused.push(rep);
                        continue;
                    }
                    s.written.push(rep.clone());
                    match h.id {
                        ID_GET if s.unsupported.contains(&h.ext2) => Some(report(
                            Header {
                                id: 0x75 | 0x8000_0000,
                                length: REPORT_SIZE as u32,
                                ext2: h.ext2 | 0x8000_0000,
                                ext3: h.ext3,
                            },
                            &[0; REPORT_SIZE - HEADER_LEN],
                        )),
                        ID_GET if !s.silent.contains(&h.ext2) => {
                            let b = s
                                .replies
                                .get(&(h.ext2, h.ext3))
                                .cloned()
                                .unwrap_or_else(|| vec![0; REPORT_SIZE - HEADER_LEN]);
                            Some(report(
                                Header {
                                    id: 0x75,
                                    length: REPORT_SIZE as u32,
                                    ext2: h.ext2,
                                    ext3: h.ext3,
                                },
                                &b,
                            ))
                        }
                        ID_SET => {
                            mirror_set(&factory, &mut s, &rep);
                            None
                        }
                        _ => None,
                    }
                };
                if let Some(r) = reply {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                    // Replies longer than one 0x140 message go out as 0x1f75 segments.
                    let msgs = if r.len() > REPORT_SIZE {
                        split(&r, REPORT_SIZE, SEGMENT_RECV_ID)
                            .into_iter()
                            .map(|mut s| {
                                s.resize(REPORT_SIZE, 0);
                                s
                            })
                            .collect()
                    } else {
                        vec![r]
                    };
                    for m in msgs {
                        if in_tx.send(m).await.is_err() {
                            return;
                        }
                    }
                }
            }
        });
        Ok(DeviceLink {
            to_device,
            from_device,
        })
    }
}
