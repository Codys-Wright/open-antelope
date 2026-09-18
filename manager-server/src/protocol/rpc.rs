//! Typed RPC methods we have observed live on the wire.
//!
//! ## Why a trait, not just enums
//!
//! Antelope's `initialize_format` schema declares **220 methods**. We
//! have observed roughly 30 of them on actual traffic; the others have
//! known names + schemas but no decoded semantics. Modelling all 220
//! as enum variants would produce an unmaintainable wall of code, much
//! of it speculative.
//!
//! Instead, every method we've observed gets a small dedicated module
//! implementing the [`RpcMethod`] trait below. A method module
//! exposes:
//!
//! * the method `NAME` (string used in the wire envelope's first slot),
//! * the [`Args`](RpcMethod::Args) tuple type (positional args),
//! * the [`Kwargs`](RpcMethod::Kwargs) struct type (named kwargs),
//! * the schema's `payload_id` integer (for cmd-0x70 dispatch).
//!
//! Unobserved methods can be added incrementally by writing one more
//! module without touching the wire layer.
//!
//! ## Wire-level dispatch primer
//!
//! Every `set_*` carries `header.report_id = 0x70` (=112) on the
//! binary path; the method is distinguished by an integer
//! [`PAYLOAD_ID`](RpcMethod::PAYLOAD_ID). On the JSON path we
//! observe (the only one currently implemented), the method name is
//! used directly. We track payload_id anyway because it's how the
//! eventual binary path will dispatch.

use serde::{de::DeserializeOwned, Serialize};

/// Marker trait for one RPC method.
///
/// Implementations are zero-sized "phantom" structs — the trait carries
/// the schema, the values flow through `Args` / `Kwargs`.
pub trait RpcMethod {
    /// The method name as it appears in the wire envelope's first
    /// positional slot.
    const NAME: &'static str;

    /// Antelope's `payload_id` for this method on the binary
    /// (cmd 0x70) dispatch path. `None` means the method does not
    /// participate in the binary path (e.g. `initialize_format`).
    const PAYLOAD_ID: Option<u8>;

    /// Whether the server fans this write out to other subscribers as
    /// a `single` notification frame. Maps directly to the
    /// `auto_send_notification` flag in the schema.
    const AUTO_SEND_NOTIFICATION: bool = false;

    /// Type of the positional args slot. For `set_mixer` this is
    /// `(u8, u8)` (mixer_id, channel). For `get_*` it is usually `()`.
    type Args: Serialize + DeserializeOwned;

    /// Type of the kwargs slot. For `set_mixer` this is
    /// [`set_mixer::Kwargs`]. For methods that take no kwargs, use
    /// [`EmptyKwargs`].
    type Kwargs: Serialize + DeserializeOwned;
}

/// Zero-field kwargs for methods that don't take any.
///
/// Serializes as an empty object `{}` to match the wire format.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmptyKwargs {}

/// Zero-element positional args for methods that take none.
///
/// Serialises as `[]` (a JSON array, not `null`) to match the wire
/// format used by methods like `set_surround_global` and the various
/// `get_*` calls.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EmptyArgs;

impl Serialize for EmptyArgs {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let seq = s.serialize_seq(Some(0))?;
        seq.end()
    }
}

impl<'de> serde::Deserialize<'de> for EmptyArgs {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // Accept either `[]` or `null` for forwards-compat.
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = EmptyArgs;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an empty JSON array `[]` or null")
            }
            fn visit_unit<E>(self) -> Result<EmptyArgs, E> { Ok(EmptyArgs) }
            fn visit_none<E>(self) -> Result<EmptyArgs, E> { Ok(EmptyArgs) }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                _seq: A,
            ) -> Result<EmptyArgs, A::Error> {
                Ok(EmptyArgs)
            }
        }
        d.deserialize_any(V)
    }
}

pub mod set_mixer;
pub mod set_stereo_link;
pub mod set_volume;
pub mod set_dim;
pub mod set_mute;
pub mod set_mono;
pub mod set_routing;
pub mod set_surround_global;
pub mod set_afx_order;
pub mod initialize_format;

pub use initialize_format::InitializeFormat;
pub use set_afx_order::SetAfxOrder;
pub use set_dim::SetDim;
pub use set_mixer::SetMixer;
pub use set_mono::SetMono;
pub use set_mute::SetMute;
pub use set_routing::SetRouting;
pub use set_stereo_link::SetStereoLink;
pub use set_surround_global::SetSurroundGlobal;
pub use set_volume::SetVolume;
