//! Length-prefixed JSON framing used on TCP ports 2029 and 2030.
//!
//! Wire format:
//!
//! ```text
//! [ u32 length, big-endian, INCLUSIVE of these 4 bytes ]
//! [ UTF-8 JSON body, (length - 4) bytes               ]
//! ```
//!
//! Frames concatenate directly with no delimiter. The body is always
//! valid UTF-8 JSON. There is no magic, no compression, no encryption.

use thiserror::Error;

/// Minimum legal frame size: header + the smallest possible JSON body
/// (`"{}"` or `"[]"`, 2 bytes), rounded up.
pub const MIN_FRAME_SIZE: usize = 4 + 2;

#[derive(Debug, Error)]
pub enum FrameError {
    #[error("buffer too short for length prefix (have {0} bytes, need 4)")]
    NeedHeader(usize),

    #[error("frame length {0} is below minimum {MIN_FRAME_SIZE}")]
    LengthTooSmall(u32),

    #[error("frame length {declared} exceeds buffer size {available}")]
    Truncated { declared: u32, available: usize },
}

/// Try to extract one frame from the front of `buf`.
///
/// On success returns `Ok((body_bytes, total_consumed))` where
/// `total_consumed` includes the 4-byte header so the caller can
/// `buf.advance(total_consumed)` (or slice).
///
/// On `Err(NeedHeader)` / `Err(Truncated)` the caller should wait for
/// more bytes and retry.
pub fn decode_frame(buf: &[u8]) -> Result<(&[u8], usize), FrameError> {
    if buf.len() < 4 {
        return Err(FrameError::NeedHeader(buf.len()));
    }
    let length = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let length_usize = length as usize;
    if length_usize < MIN_FRAME_SIZE {
        return Err(FrameError::LengthTooSmall(length));
    }
    if buf.len() < length_usize {
        return Err(FrameError::Truncated {
            declared: length,
            available: buf.len(),
        });
    }
    Ok((&buf[4..length_usize], length_usize))
}

/// Prepend a length prefix to `body` and return the full frame bytes.
///
/// The resulting `Vec<u8>` is `body.len() + 4` bytes long, with the
/// first 4 bytes being the inclusive big-endian u32 length.
pub fn encode_frame(body: &[u8]) -> Vec<u8> {
    let total = body.len() + 4;
    assert!(total <= u32::MAX as usize, "frame body too large");
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&(total as u32).to_be_bytes());
    out.extend_from_slice(body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_simple() {
        let body = br#"{"hello":"world"}"#;
        let frame = encode_frame(body);
        // 4-byte header + 17-byte body = 21
        assert_eq!(frame.len(), body.len() + 4);
        assert_eq!(u32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize, frame.len());

        let (decoded, consumed) = decode_frame(&frame).unwrap();
        assert_eq!(decoded, body);
        assert_eq!(consumed, frame.len());
    }

    #[test]
    fn need_header() {
        assert!(matches!(decode_frame(&[]).unwrap_err(), FrameError::NeedHeader(0)));
        assert!(matches!(decode_frame(&[0u8; 3]).unwrap_err(), FrameError::NeedHeader(3)));
    }

    #[test]
    fn truncated() {
        // Length says 100, but only 4 bytes after the header.
        let mut buf = (100u32).to_be_bytes().to_vec();
        buf.extend_from_slice(&[0u8; 4]);
        assert!(matches!(decode_frame(&buf).unwrap_err(), FrameError::Truncated { .. }));
    }

    #[test]
    fn realistic_cyclic_header_value() {
        // From capture #2: the very first frame on stream 1 was 4447 bytes total.
        let length: u32 = 4447;
        let mut buf = length.to_be_bytes().to_vec();
        // Pad with a minimal JSON body up to the declared length.
        let body_size = (length as usize) - 4;
        let mut body = Vec::with_capacity(body_size);
        body.extend_from_slice(b"{\"type\":\"cyclic\"");
        body.extend(std::iter::repeat(b' ').take(body_size - body.len() - 1));
        body.push(b'}');
        buf.extend_from_slice(&body);

        let (decoded, consumed) = decode_frame(&buf).unwrap();
        assert_eq!(consumed, length as usize);
        assert_eq!(decoded.len(), body_size);
    }

    #[test]
    fn two_frames_concatenated() {
        let a = encode_frame(br#"{"first":1}"#);
        let b = encode_frame(br#"{"second":2}"#);
        let stream = [a.as_slice(), b.as_slice()].concat();

        let (body0, consumed0) = decode_frame(&stream).unwrap();
        assert_eq!(body0, br#"{"first":1}"#);

        let (body1, consumed1) = decode_frame(&stream[consumed0..]).unwrap();
        assert_eq!(body1, br#"{"second":2}"#);
        assert_eq!(consumed0 + consumed1, stream.len());
    }
}
