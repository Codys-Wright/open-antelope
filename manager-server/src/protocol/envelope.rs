//! JSON envelopes that travel inside framed TCP messages.
//!
//! Two distinct shapes carry traffic on the same socket, depending on
//! direction:
//!
//! ## Server → client: a tagged JSON object
//!
//! ```json
//! { "type": "<cyclic|single|notification>",
//!   "protocol_version": 1,
//!   "header": { "cmd": <int>, "seq": <int>, "ext2": <int>, "ext3": <int> },
//!   "contents": <object|string> }
//! ```
//!
//! See [`ServerFrame`] for the typed view.
//!
//! ## Client → server: a positional JSON array
//!
//! ```json
//! [ "<method_name>", [ <args>... ], { <kwargs>... } ]
//! ```
//!
//! See [`RpcCall`] (untyped) and [`ClientCall`] (typed via the
//! [`crate::protocol::rpc::RpcMethod`] trait).

use std::fmt;

use serde::de::{self, SeqAccess, Visitor};
use serde::ser::SerializeTuple;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use super::rpc::RpcMethod;

/// Header carried by every server-side `cyclic` and most `single` frames.
///
/// `seq` advances on writes within a single cmd-class. Idle cyclic
/// pushes carry the most recent seq so clients can ack-correlate
/// previous writes.
///
/// `ext2`/`ext3` semantics are cmd-dependent. For cmd 115 cyclic,
/// `ext2` is observed to be `0x3FFFFFFF` (a 30-bit "all valid" bitmap).
/// For cmd 117 single replies, `ext2` carries small bitmaps like 0x11
/// or 0x03 indicating which contents fields are present.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub cmd: u32,
    pub seq: u64,
    pub ext2: u64,
    pub ext3: u64,
}

/// One server-emitted frame (the JSON object after its 4-byte length
/// prefix has been removed).
///
/// Three variants observed live; serde's internally-tagged dispatch on
/// `type` matches Antelope's choice exactly.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ServerFrame {
    /// Periodic full-state push. Cmd is per-device-class (115 = the
    /// Galaxy 32 master state cyclic; 131 = `afx_meters`).
    Cyclic {
        /// Always `1` in observed traffic.
        protocol_version: u32,
        header: Header,
        /// Free-form per-cmd contents. Decoded into a typed view by
        /// the corresponding `crate::model` types.
        contents: Value,
    },

    /// Single-shot state delta or RPC reply. Cmd 117 is the most
    /// common; cmd 227 has been observed once during Launcher
    /// startup as a 5-key reply (probably the `initialize_format`
    /// ack).
    Single {
        /// Optional in `single` frames — observed in some, omitted in
        /// others.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        protocol_version: Option<u32>,
        header: Header,
        contents: Value,
    },

    /// Human-readable status text emitted on the admin channel
    /// (port 2029). No `header`, no `protocol_version`.
    Notification {
        /// Plain text with embedded `\n` newlines, intended for a
        /// status panel.
        contents: String,
        /// Observed: `"running"`. Likely also `"stopped"`,
        /// `"error"`, etc.
        state: String,
    },
}

impl ServerFrame {
    pub fn header(&self) -> Option<&Header> {
        match self {
            ServerFrame::Cyclic { header, .. } | ServerFrame::Single { header, .. } => Some(header),
            ServerFrame::Notification { .. } => None,
        }
    }

    pub fn contents_value(&self) -> &Value {
        match self {
            ServerFrame::Cyclic { contents, .. } | ServerFrame::Single { contents, .. } => contents,
            ServerFrame::Notification { .. } => panic!("notification frame has no contents Value"),
        }
    }
}

/// Untyped client-side RPC call: `[method, args, kwargs]`.
///
/// This is the common denominator that every observed call uses. For
/// strongly-typed access to a known method, see [`ClientCall`].
#[derive(Debug, Clone, PartialEq)]
pub struct RpcCall {
    pub method: String,
    pub args: Vec<Value>,
    pub kwargs: serde_json::Map<String, Value>,
}

impl RpcCall {
    pub fn new(method: impl Into<String>) -> Self {
        Self {
            method: method.into(),
            args: Vec::new(),
            kwargs: serde_json::Map::new(),
        }
    }

    pub fn with_args(mut self, args: Vec<Value>) -> Self {
        self.args = args;
        self
    }

    pub fn with_kwargs(mut self, kwargs: serde_json::Map<String, Value>) -> Self {
        self.kwargs = kwargs;
        self
    }
}

impl Serialize for RpcCall {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut t = s.serialize_tuple(3)?;
        t.serialize_element(&self.method)?;
        t.serialize_element(&self.args)?;
        t.serialize_element(&self.kwargs)?;
        t.end()
    }
}

impl<'de> Deserialize<'de> for RpcCall {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = RpcCall;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("[method_name, args_array, kwargs_object]")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<RpcCall, A::Error> {
                let method: String = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(0, &self))?;
                let args: Vec<Value> = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(1, &self))?;
                let kwargs: serde_json::Map<String, Value> = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(2, &self))?;
                Ok(RpcCall {
                    method,
                    args,
                    kwargs,
                })
            }
        }
        d.deserialize_seq(V)
    }
}

/// Strongly-typed client call. Use this when you have a Rust struct
/// implementing [`RpcMethod`] for a known method.
///
/// ```ignore
/// use antelope_manager_server::protocol::rpc::set_mixer::SetMixer;
/// let call = ClientCall::<SetMixer>::new(
///     SetMixer::args(/* mixer_id */ 0, /* channel */ 1),
///     SetMixer::kwargs(/* sender */ 1, /* level */ 6, /* pan */ 32,
///                      /* mute */ false, /* solo */ false, /* send */ 96),
/// );
/// let json = serde_json::to_string(&call).unwrap();
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct ClientCall<M: RpcMethod> {
    pub args: M::Args,
    pub kwargs: M::Kwargs,
}

impl<M: RpcMethod> ClientCall<M> {
    pub fn new(args: M::Args, kwargs: M::Kwargs) -> Self {
        Self { args, kwargs }
    }
}

impl<M: RpcMethod> Serialize for ClientCall<M>
where
    M::Args: Serialize,
    M::Kwargs: Serialize,
{
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut t = s.serialize_tuple(3)?;
        t.serialize_element(M::NAME)?;
        t.serialize_element(&self.args)?;
        t.serialize_element(&self.kwargs)?;
        t.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real cyclic frame body from capture #2 (truncated to keep this
    /// test self-contained — the full sample lives in
    /// `notes/samples/cyclic_state_galaxy32_idle.json`).
    const CYCLIC_SAMPLE: &str = r#"{
        "type": "cyclic",
        "protocol_version": 1,
        "header": {"cmd": 115, "seq": 320, "ext2": 1073741823, "ext3": 0},
        "contents": {"current_preset": 0, "power_on": 1}
    }"#;

    /// Real notification frame body from capture #2.
    const NOTIFICATION_SAMPLE: &str = r#"{
        "type": "notification",
        "contents": "Server ver. 1.8.19 running on 192.168.0.38\nStatus: running\n",
        "state": "running"
    }"#;

    #[test]
    fn cyclic_round_trips() {
        let f: ServerFrame = serde_json::from_str(CYCLIC_SAMPLE).unwrap();
        match &f {
            ServerFrame::Cyclic { protocol_version, header, contents } => {
                assert_eq!(*protocol_version, 1);
                assert_eq!(header.cmd, 115);
                assert_eq!(header.seq, 320);
                assert_eq!(header.ext2, 0x3FFFFFFF);
                assert!(contents.is_object());
            }
            _ => panic!("expected cyclic"),
        }
        let s = serde_json::to_string(&f).unwrap();
        let f2: ServerFrame = serde_json::from_str(&s).unwrap();
        assert_eq!(f, f2);
    }

    #[test]
    fn notification_round_trips() {
        let f: ServerFrame = serde_json::from_str(NOTIFICATION_SAMPLE).unwrap();
        match &f {
            ServerFrame::Notification { state, .. } => assert_eq!(state, "running"),
            _ => panic!("expected notification"),
        }
    }

    #[test]
    fn rpc_call_round_trips() {
        let json = r#"["set_mixer", [0, 2], {"sender": 2, "level": 6, "pan": 62, "mute": 1, "solo": 0, "send": 96}]"#;
        let call: RpcCall = serde_json::from_str(json).unwrap();
        assert_eq!(call.method, "set_mixer");
        assert_eq!(call.args.len(), 2);
        assert_eq!(call.kwargs.len(), 6);
        // Re-encode and re-decode so we know the shape is stable.
        let s = serde_json::to_string(&call).unwrap();
        let call2: RpcCall = serde_json::from_str(&s).unwrap();
        assert_eq!(call, call2);
    }
}
