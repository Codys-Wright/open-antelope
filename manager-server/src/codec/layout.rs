//! Schema field layouts: the client's `[name, type, bits?, default?]`
//! lists turned into byte/bit positions, plus JSON <-> bytes conversion.
//!
//! Antelope's Manager Server builds a `ctypes.Structure` (`_pack_ = 1`) from
//! each list, so the wire layout is whatever CPython 3.8 ctypes produces on a
//! non-Windows host (notes/2026-12-14_device-protocol.md §2.2):
//!
//! - every integer field is a bitfield; no `bits` means the type's width;
//! - bits are allocated LSB-first in a storage unit of the field's type,
//!   stored little-endian;
//! - a field continues the open unit when its type is no wider and the bits
//!   still fit; it *expands* the unit when its type is wider and the bits fit
//!   the wider unit; otherwise it opens a new unit at the next byte;
//! - floats, arrays and nested structs are plain members and close the open
//!   unit;
//! - no padding anywhere.
//!
//! This is a port of `tools/antelope_codec.py`, which stays the test oracle
//! (`tests/codec_vectors.rs`).

use serde_json::{Map, Number, Value};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum LayoutError {
    #[error("unknown scalar type `{0}`")]
    UnknownType(String),
    #[error("bad type spec {0}")]
    BadSpec(String),
    #[error("field `{name}`: {why}")]
    Field { name: String, why: String },
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum EncodeError {
    #[error("missing argument `{0}`")]
    Missing(String),
    #[error("field `{field}`: {why}")]
    Value { field: String, why: String },
}

/// Scalar kinds understood by the schema (ctypes `c_<name>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scalar {
    Int { size: usize, signed: bool },
    Float { size: usize },
    Char,
}

impl Scalar {
    pub fn parse(name: &str) -> Result<Self, LayoutError> {
        use Scalar::*;
        Ok(match name {
            "byte" | "int8" => Int {
                size: 1,
                signed: true,
            },
            "ubyte" | "uint8" | "bool" => Int {
                size: 1,
                signed: false,
            },
            "char" => Char,
            "short" | "int16" => Int {
                size: 2,
                signed: true,
            },
            "ushort" | "uint16" => Int {
                size: 2,
                signed: false,
            },
            "int" | "int32" => Int {
                size: 4,
                signed: true,
            },
            "uint" | "uint32" => Int {
                size: 4,
                signed: false,
            },
            "long" | "int64" | "longlong" => Int {
                size: 8,
                signed: true,
            },
            "ulong" | "uint64" | "ulonglong" => Int {
                size: 8,
                signed: false,
            },
            "float" => Float { size: 4 },
            "double" => Float { size: 8 },
            other => return Err(LayoutError::UnknownType(other.to_owned())),
        })
    }

    pub fn size(self) -> usize {
        match self {
            Scalar::Int { size, .. } | Scalar::Float { size } => size,
            Scalar::Char => 1,
        }
    }

    /// Integers and chars are ctypes bitfields; floats are not.
    fn is_bitfield(self) -> bool {
        !matches!(self, Scalar::Float { .. })
    }

    fn signed(self) -> bool {
        matches!(self, Scalar::Int { signed: true, .. })
    }
}

/// A laid-out type.
#[derive(Debug, Clone, PartialEq)]
pub enum Type {
    Scalar(Scalar),
    Array { elem: Box<Type>, count: usize },
    Struct(Struct),
}

/// A laid-out structure: members at byte offsets, total size.
#[derive(Debug, Clone, PartialEq)]
pub struct Struct {
    pub fields: Vec<Slot>,
    pub size: usize,
}

/// One struct member. Integer members carry `(bitofs, bitlen)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    pub name: String,
    pub ty: Type,
    pub offset: usize,
    pub bits: Option<(u32, u32)>,
    /// Schema default (4th list element). `Some` means "not positional".
    pub default: Option<Value>,
}

impl Type {
    pub fn size(&self) -> usize {
        match self {
            Type::Scalar(s) => s.size(),
            Type::Array { elem, count } => elem.size() * count,
            Type::Struct(s) => s.size,
        }
    }

    /// Parse a schema type spec: `"ubyte"`, `"ubyte * 20"`, `"20 * ubyte"`,
    /// `{"fields": [...], "count"?: n}` or `{"elem_type": T, "count": n}`.
    pub fn parse(spec: &Value) -> Result<Type, LayoutError> {
        match spec {
            Value::String(s) => {
                let parts: Vec<&str> = s.split('*').map(str::trim).collect();
                match parts.as_slice() {
                    [one] => Ok(Type::Scalar(Scalar::parse(one)?)),
                    [a, b] => {
                        let (elem, count) = match (Scalar::parse(a), b.parse::<usize>()) {
                            (Ok(e), Ok(n)) => (e, n),
                            _ => {
                                let n = a
                                    .parse::<usize>()
                                    .map_err(|_| LayoutError::BadSpec(s.clone()))?;
                                (Scalar::parse(b)?, n)
                            }
                        };
                        Ok(Type::Array {
                            elem: Box::new(Type::Scalar(elem)),
                            count,
                        })
                    }
                    _ => Err(LayoutError::BadSpec(s.clone())),
                }
            }
            Value::Object(o) => {
                let count = o.get("count").and_then(Value::as_u64).map(|n| n as usize);
                if let Some(fields) = o.get("fields") {
                    let st = Type::Struct(Struct::layout(fields)?);
                    Ok(match count {
                        Some(count) => Type::Array {
                            elem: Box::new(st),
                            count,
                        },
                        None => st,
                    })
                } else if let Some(elem) = o.get("elem_type") {
                    let count = count.ok_or_else(|| LayoutError::BadSpec(spec.to_string()))?;
                    Ok(Type::Array {
                        elem: Box::new(Type::parse(elem)?),
                        count,
                    })
                } else {
                    Err(LayoutError::BadSpec(spec.to_string()))
                }
            }
            other => Err(LayoutError::BadSpec(other.to_string())),
        }
    }
}

impl Struct {
    /// Lay out a `[[name, type, bits?, default?], ...]` list (ctypes rules,
    /// non-Windows, `_pack_ = 1`).
    pub fn layout(fields: &Value) -> Result<Struct, LayoutError> {
        let list = fields
            .as_array()
            .ok_or_else(|| LayoutError::BadSpec(fields.to_string()))?;
        let mut slots = Vec::with_capacity(list.len());
        let mut offset = 0usize; // next free byte
        let mut unit_bits = 0u32; // width of the open bitfield unit (0: none)
        let mut bitofs = 0u32;
        for desc in list {
            let d = desc
                .as_array()
                .filter(|d| d.len() >= 2)
                .ok_or_else(|| LayoutError::BadSpec(desc.to_string()))?;
            let name = d[0]
                .as_str()
                .ok_or_else(|| LayoutError::BadSpec(desc.to_string()))?
                .to_owned();
            let ty = Type::parse(&d[1])?;
            let bits = d.get(2).and_then(Value::as_u64).map(|b| b as u32);
            let default = d.get(3).filter(|v| !v.is_null()).cloned();
            let err = |why: &str| LayoutError::Field {
                name: name.clone(),
                why: why.to_owned(),
            };

            let scalar = match &ty {
                Type::Scalar(s) if s.is_bitfield() => *s,
                _ => {
                    if bits.is_some() && !matches!(ty, Type::Array { .. }) {
                        return Err(err("bit length on a non-integer type"));
                    }
                    let size = ty.size();
                    slots.push(Slot {
                        name,
                        ty,
                        offset,
                        bits: None,
                        default,
                    });
                    offset += size;
                    unit_bits = 0;
                    bitofs = 0;
                    continue;
                }
            };
            let width = (scalar.size() * 8) as u32;
            let bits = bits.unwrap_or(width);
            if bits == 0 || bits > width {
                return Err(err("bit length does not fit the type"));
            }
            if unit_bits != 0 && width <= unit_bits && bitofs + bits <= unit_bits {
                // Continue the open unit. ctypes puts the member at the last
                // `size` bytes of the unit with the bit offset relative to the
                // unit start; only same-width continuation is meaningful.
                if width != unit_bits {
                    return Err(err("mixed-width bitfield continuation"));
                }
                slots.push(Slot {
                    name,
                    ty,
                    offset: offset - scalar.size(),
                    bits: Some((bitofs, bits)),
                    default,
                });
                bitofs += bits;
            } else if unit_bits != 0 && width >= unit_bits && bitofs + bits <= width {
                // Expand the open unit to the wider type.
                offset += scalar.size() - (unit_bits / 8) as usize;
                unit_bits = width;
                slots.push(Slot {
                    name,
                    ty,
                    offset: offset - scalar.size(),
                    bits: Some((bitofs, bits)),
                    default,
                });
                bitofs += bits;
            } else {
                unit_bits = width;
                slots.push(Slot {
                    name,
                    ty,
                    offset,
                    bits: Some((0, bits)),
                    default,
                });
                offset += scalar.size();
                bitofs = bits;
            }
        }
        Ok(Struct {
            fields: slots,
            size: offset,
        })
    }
}

// ------------------------------------------------------------------ decode

fn read_uint(buf: &[u8], at: usize, size: usize) -> u64 {
    let mut raw = [0u8; 8];
    let end = (at + size).min(buf.len());
    if at < end {
        raw[..end - at].copy_from_slice(&buf[at..end]);
    }
    u64::from_le_bytes(raw)
}

fn int_value(v: u64, bitlen: u32, signed: bool) -> Value {
    let mask = if bitlen >= 64 {
        u64::MAX
    } else {
        (1u64 << bitlen) - 1
    };
    let v = v & mask;
    if signed && bitlen > 0 && (v >> (bitlen - 1)) & 1 == 1 {
        let s = if bitlen >= 64 {
            v as i64
        } else {
            (v as i64) - (1i64 << bitlen)
        };
        Value::Number(Number::from(s))
    } else {
        Value::Number(Number::from(v))
    }
}

fn float_value(f: f64) -> Value {
    Number::from_f64(f)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

/// Decode a C char array the way ctypes + `bytes.decode()` do: up to the
/// first NUL, `""` when it is not valid UTF-8.
fn char_array(bytes: &[u8]) -> Value {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    Value::String(String::from_utf8(bytes[..end].to_vec()).unwrap_or_default())
}

/// Read a value of type `ty` at `base` (short buffers read as zeros).
pub fn decode(ty: &Type, buf: &[u8], base: usize) -> Value {
    match ty {
        Type::Struct(st) => Value::Object(decode_struct(st, buf, base)),
        Type::Array { elem, count } => {
            if matches!(**elem, Type::Scalar(Scalar::Char)) {
                let start = base.min(buf.len());
                let end = (base + count).min(buf.len());
                return char_array(&buf[start..end]);
            }
            let es = elem.size();
            Value::Array(
                (0..*count)
                    .map(|i| decode(elem, buf, base + i * es))
                    .collect(),
            )
        }
        Type::Scalar(s) => scalar_value(*s, buf, base, None),
    }
}

fn scalar_value(s: Scalar, buf: &[u8], at: usize, bits: Option<(u32, u32)>) -> Value {
    match s {
        Scalar::Float { size: 4 } => {
            float_value(f32::from_bits(read_uint(buf, at, 4) as u32) as f64)
        }
        Scalar::Float { .. } => float_value(f64::from_bits(read_uint(buf, at, 8))),
        _ => {
            let raw = read_uint(buf, at, s.size());
            let (ofs, len) = bits.unwrap_or((0, (s.size() * 8) as u32));
            int_value(raw >> ofs, len, s.signed())
        }
    }
}

pub fn decode_struct(st: &Struct, buf: &[u8], base: usize) -> Map<String, Value> {
    let mut out = Map::new();
    for slot in &st.fields {
        let v = match (&slot.ty, slot.bits) {
            (Type::Scalar(s), bits @ Some(_)) => scalar_value(*s, buf, base + slot.offset, bits),
            (ty, _) => decode(ty, buf, base + slot.offset),
        };
        out.insert(slot.name.clone(), v);
    }
    out
}

// ------------------------------------------------------------------ encode

/// `{"__class__": "bytes", "__value__": [...]}` (Antelope's `utils.to_json`).
fn as_bytes_object(v: &Value) -> Option<&Vec<Value>> {
    let o = v.as_object()?;
    if o.get("__class__")?.as_str()? == "bytes" {
        o.get("__value__")?.as_array()
    } else {
        None
    }
}

fn to_int(v: &Value, field: &str) -> Result<i128, EncodeError> {
    let bad = |why: String| EncodeError::Value {
        field: field.to_owned(),
        why,
    };
    match v {
        Value::Bool(b) => Ok(*b as i128),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i as i128)
            } else if let Some(u) = n.as_u64() {
                Ok(u as i128)
            } else {
                Ok(n.as_f64().unwrap_or(0.0).trunc() as i128)
            }
        }
        Value::String(s) if s.chars().count() == 1 => Ok(s.chars().next().unwrap() as i128),
        other => Err(bad(format!("expected an integer, got {other}"))),
    }
}

fn put_bits(buf: &mut [u8], at: usize, size: usize, bits: (u32, u32), value: i128) {
    let (ofs, len) = bits;
    let mask: u64 = if len >= 64 {
        u64::MAX
    } else {
        (1u64 << len) - 1
    };
    let mut raw = read_uint(buf, at, size);
    raw = (raw & !(mask << ofs)) | (((value as u64) & mask) << ofs);
    let bytes = raw.to_le_bytes();
    buf[at..at + size].copy_from_slice(&bytes[..size]);
}

/// Write `value` as type `ty` at `base`. Structs take an object (missing
/// members stay zero) or, leniently, a positional list; arrays take a list,
/// a string (char arrays) or a bytes object. Integers are masked to their
/// width like ctypes does.
pub fn encode(
    ty: &Type,
    value: &Value,
    buf: &mut [u8],
    base: usize,
    field: &str,
) -> Result<(), EncodeError> {
    if value.is_null() {
        return Ok(());
    }
    match ty {
        Type::Struct(st) => encode_struct(st, value, buf, base, field),
        Type::Array { elem, count } => {
            let owned;
            let items: &Vec<Value> = if let Some(b) = as_bytes_object(value) {
                b
            } else if let Value::String(s) = value {
                owned = s.bytes().map(|b| Value::from(b)).collect::<Vec<_>>();
                &owned
            } else if let Value::Array(a) = value {
                a
            } else {
                return Err(EncodeError::Value {
                    field: field.to_owned(),
                    why: format!("expected a list, got {value}"),
                });
            };
            if items.len() > *count {
                return Err(EncodeError::Value {
                    field: field.to_owned(),
                    why: format!("{} elements for an array of {count}", items.len()),
                });
            }
            let es = elem.size();
            for (i, v) in items.iter().enumerate() {
                encode(elem, v, buf, base + i * es, field)?;
            }
            Ok(())
        }
        Type::Scalar(s) => encode_scalar(*s, value, buf, base, None, field),
    }
}

fn encode_scalar(
    s: Scalar,
    value: &Value,
    buf: &mut [u8],
    at: usize,
    bits: Option<(u32, u32)>,
    field: &str,
) -> Result<(), EncodeError> {
    match s {
        Scalar::Float { size } => {
            let f = value.as_f64().ok_or_else(|| EncodeError::Value {
                field: field.to_owned(),
                why: format!("expected a number, got {value}"),
            })?;
            if size == 4 {
                buf[at..at + 4].copy_from_slice(&(f as f32).to_le_bytes());
            } else {
                buf[at..at + 8].copy_from_slice(&f.to_le_bytes());
            }
            Ok(())
        }
        _ => {
            let size = s.size();
            let bits = bits.unwrap_or((0, (size * 8) as u32));
            put_bits(buf, at, size, bits, to_int(value, field)?);
            Ok(())
        }
    }
}

fn encode_slot(slot: &Slot, value: &Value, buf: &mut [u8], base: usize) -> Result<(), EncodeError> {
    if value.is_null() {
        return Ok(());
    }
    match (&slot.ty, slot.bits) {
        (Type::Scalar(s), bits @ Some(_)) => {
            encode_scalar(*s, value, buf, base + slot.offset, bits, &slot.name)
        }
        (ty, _) => encode(ty, value, buf, base + slot.offset, &slot.name),
    }
}

pub fn encode_struct(
    st: &Struct,
    value: &Value,
    buf: &mut [u8],
    base: usize,
    field: &str,
) -> Result<(), EncodeError> {
    match value {
        Value::Object(o) => {
            for slot in &st.fields {
                if let Some(v) = o.get(&slot.name) {
                    encode_slot(slot, v, buf, base)?;
                }
            }
            Ok(())
        }
        Value::Array(a) => {
            if a.len() > st.fields.len() {
                return Err(EncodeError::Value {
                    field: field.to_owned(),
                    why: "too many struct members".into(),
                });
            }
            for (slot, v) in st.fields.iter().zip(a) {
                encode_slot(slot, v, buf, base)?;
            }
            Ok(())
        }
        other => Err(EncodeError::Value {
            field: field.to_owned(),
            why: format!("expected an object, got {other}"),
        }),
    }
}

/// Encode a top-level struct from a name -> value map into a fresh buffer.
pub fn encode_fields(st: &Struct, values: &Map<String, Value>) -> Result<Vec<u8>, EncodeError> {
    let mut buf = vec![0u8; st.size];
    for slot in &st.fields {
        if let Some(v) = values.get(&slot.name) {
            encode_slot(slot, v, &mut buf, 0)?;
        }
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mixer_strip_packs_pan_mute_solo_into_one_byte() {
        let st = Struct::layout(&json!([
            ["mixer_id", "ubyte"],
            ["channel", "ubyte"],
            ["level", "ubyte"],
            ["pan", "ubyte", 6],
            ["mute", "ubyte", 1],
            ["solo", "ubyte", 1],
            ["send", "ubyte"]
        ]))
        .unwrap();
        assert_eq!(st.size, 5);
        let pan = &st.fields[3];
        assert_eq!((pan.offset, pan.bits), (3, Some((0, 6))));
        assert_eq!((st.fields[5].offset, st.fields[5].bits), (3, Some((7, 1))));
        let v = json!({"mixer_id": 0, "channel": 2, "level": 6, "pan": 62, "mute": 1, "solo": 0, "send": 96});
        let bytes = encode_fields(&st, v.as_object().unwrap()).unwrap();
        assert_eq!(bytes, [0, 2, 6, 0x7e, 0x60]);
        assert_eq!(Value::Object(decode_struct(&st, &bytes, 0)), v);
    }

    #[test]
    fn uint16_bitfields_share_a_unit_and_ubyte_starts_a_new_one() {
        let st = Struct::layout(&json!([
            ["volume", "uint16", 10],
            ["mute", "uint16", 1],
            ["dim", "uint16", 1],
            ["mono", "uint16", 1],
            ["volume_flag", "uint16", 1],
            ["reserved0", "uint16", 2],
            ["trim", "ubyte", 5],
            ["reserved1", "ubyte", 3]
        ]))
        .unwrap();
        assert_eq!(st.size, 3);
        assert_eq!(st.fields[6].offset, 2);
    }

    #[test]
    fn signed_bitfield_sign_extends() {
        let st = Struct::layout(&json!([["a", "ubyte", 4], ["b", "byte", 4]])).unwrap();
        // ubyte unit (8 bits) then byte (8 bits, same width): continues.
        assert_eq!(st.size, 1);
        let d = decode_struct(&st, &[0xf2], 0);
        assert_eq!(d["a"], json!(2));
        assert_eq!(d["b"], json!(-1));
    }

    #[test]
    fn expand_rule_widens_the_open_unit() {
        // ubyte:4 open, then uint16:4 -> wider type, fits: expand to 2 bytes.
        let st = Struct::layout(&json!([["a", "ubyte", 4], ["b", "uint16", 4]])).unwrap();
        assert_eq!(st.size, 2);
        assert_eq!(st.fields[1].offset, 0);
        assert_eq!(st.fields[1].bits, Some((4, 4)));
    }

    #[test]
    fn char_arrays_decode_to_strings() {
        let st = Struct::layout(&json!([["name", "char * 8"], ["n", "uint8"]])).unwrap();
        let d = decode_struct(&st, b"Galaxy\0\0\x07", 0);
        assert_eq!(d["name"], json!("Galaxy"));
        assert_eq!(d["n"], json!(7));
    }
}
