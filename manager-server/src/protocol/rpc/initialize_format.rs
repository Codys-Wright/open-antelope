//! `initialize_format` — the connection handshake.
//!
//! Wire form (capture #3):
//!
//! ```json
//! ["initialize_format", [{
//!   "authorative": true,           // sic — typo preserved by Antelope
//!   "version": 24,
//!   "cyclic_reports": { "0x73": [[field, type, count?], ...], ... },
//!   "requests": { "<method>": { "header": ..., "params": ..., "returns": ... }, ... }
//! }], {}]
//! ```
//!
//! The client uploads a self-describing schema spec covering every
//! cyclic report it expects to receive and every RPC it expects to be
//! able to call. The server adopts the schema for that connection.
//!
//! For our purposes we keep the body as opaque JSON and parse named
//! sections on demand. The full ~75 KB sample is at
//! `notes/samples/client_initialize_format.json`; the canonical schema
//! is `notes/samples/rpc_schema_full.json`.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{EmptyKwargs, RpcMethod};

#[derive(Debug, Clone, Copy)]
pub struct InitializeFormat;

impl RpcMethod for InitializeFormat {
    const NAME: &'static str = "initialize_format";
    /// Handshake does not participate in the cmd-0x70 binary path.
    const PAYLOAD_ID: Option<u8> = None;
    type Args = (FormatSpec,);
    type Kwargs = EmptyKwargs;
}

pub type Args = (FormatSpec,);

/// The schema spec uploaded as the single positional arg.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormatSpec {
    /// `true` in observed traffic. Note the typo (`authoritative`).
    /// Preserved verbatim for wire compatibility.
    pub authorative: bool,

    /// Schema version. Observed: `24`. Tied to server/firmware version
    /// pairs.
    pub version: u32,

    /// Per-cmd-code cyclic_report schemas. Keys are hex strings (e.g.
    /// `"0x73"` for cmd 115); values are arrays of
    /// `[field_name, type_name, count?]` tuples. We keep an
    /// `IndexMap` so iteration order matches the wire.
    #[serde(default)]
    pub cyclic_reports: IndexMap<String, Vec<FieldDecl>>,

    /// Single-frame report schemas, same shape as `cyclic_reports`.
    /// Optional — older versions omit this key.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub single_reports: IndexMap<String, Vec<FieldDecl>>,

    /// Per-RPC schemas keyed by method name.
    #[serde(default)]
    pub requests: IndexMap<String, RequestSpec>,

    /// Catch-all for keys we haven't typed yet so unknown fields
    /// round-trip losslessly.
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

/// One field declaration: `[name, type, count?]`. Count, when present,
/// is **bits** (not bytes) for sub-byte fields.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FieldDecl {
    NamedTyped(String, String),
    NamedTypedSized(String, String, u32),
}

impl FieldDecl {
    pub fn name(&self) -> &str {
        match self {
            FieldDecl::NamedTyped(n, _) | FieldDecl::NamedTypedSized(n, _, _) => n,
        }
    }
    pub fn type_name(&self) -> &str {
        match self {
            FieldDecl::NamedTyped(_, t) | FieldDecl::NamedTypedSized(_, t, _) => t,
        }
    }
    pub fn bit_width(&self) -> Option<u32> {
        match self {
            FieldDecl::NamedTyped(_, _) => None,
            FieldDecl::NamedTypedSized(_, _, n) => Some(*n),
        }
    }
}

/// Per-RPC schema entry from `requests`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RequestSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<RequestHeader>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<ParamsSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub returns: Option<ReturnsSpec>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_send_notification: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestHeader {
    /// Hex string in the source schema (e.g. `"0x70"`).
    pub report_id: String,
    pub ext2: u32,
    pub ext3: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParamsSpec {
    pub payload_id: u32,
    pub fields: Vec<FieldDecl>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReturnsSpec {
    pub fields: Vec<FieldDecl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
}
