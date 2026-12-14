//! Segmented reports (notes/2026-12-14_device-protocol.md §3.3).
//!
//! Header `{id, chunk_len + 16, total_len, offset}` then the chunk.
//! Device -> host uses id 0x1f75; host -> device 0x1f74 (only needed when a
//! transport has a maximum packet size; the Galaxy over `/dev/galaxyN`
//! takes whole reports up to 0x4f0 bytes, so we never split).

use super::report::{Header, HEADER_LEN};

pub const SEGMENT_SEND_ID: u32 = 0x1f74;
pub const SEGMENT_RECV_ID: u32 = 0x1f75;

/// What feeding one device report produced.
#[derive(Debug, PartialEq, Eq)]
pub enum Fed {
    /// Not a segment: route the report as is.
    Whole(Vec<u8>),
    /// A segment completed a report.
    Reassembled(Vec<u8>),
    /// A segment; more are needed.
    Partial,
}

/// Device -> host reassembly, like Antelope's `HWDevice._parse_segment`:
/// append `data[16 .. 16 + word1]` (word 1 counts the header too, so up to
/// 304 bytes of a 320-byte message, padding included), restart at offset 0,
/// deliver once the buffer reaches `total_len`.
#[derive(Debug, Default)]
pub struct Reassembler {
    buf: Option<Vec<u8>>,
}

impl Reassembler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, data: &[u8]) -> Fed {
        let Some(h) = Header::parse(data) else {
            return Fed::Whole(data.to_vec());
        };
        if h.id != SEGMENT_RECV_ID {
            return Fed::Whole(data.to_vec());
        }
        if h.ext3 == 0 || self.buf.is_none() {
            self.buf = Some(Vec::new());
        }
        let buf = self.buf.as_mut().unwrap();
        let end = (HEADER_LEN + h.length as usize).min(data.len());
        if end > HEADER_LEN {
            buf.extend_from_slice(&data[HEADER_LEN..end]);
        }
        if buf.len() < h.ext2 as usize {
            return Fed::Partial;
        }
        Fed::Reassembled(self.buf.take().unwrap())
    }
}

/// Host -> device segmentation (the Windows TB path), for completeness and
/// for the fake device.
pub fn split(report: &[u8], max_pkt: usize, id: u32) -> Vec<Vec<u8>> {
    let chunk = max_pkt - HEADER_LEN;
    let mut out = Vec::new();
    let mut off = 0;
    while off < report.len() {
        let c = &report[off..(off + chunk).min(report.len())];
        let mut seg = Header {
            id,
            length: (c.len() + HEADER_LEN) as u32,
            ext2: report.len() as u32,
            ext3: off as u32,
        }
        .to_bytes()
        .to_vec();
        seg.extend_from_slice(c);
        out.push(seg);
        off += c.len();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real 0x1f75 message carrying a 0x83 AFX-meter report (device
    /// protocol note §3.4, payload 2).
    #[test]
    fn real_0x83_segment_reassembles() {
        let mut seg =
            hex::decode("751f000040010000680000000000000083000000680000000000000000000000");
        seg.resize(320, 0);
        let mut r = Reassembler::new();
        let Fed::Reassembled(rep) = r.feed(&seg) else {
            panic!("expected a report")
        };
        let h = Header::parse(&rep).unwrap();
        assert_eq!((h.id, h.length), (0x83, 104));
        assert_eq!(
            rep.len(),
            304,
            "the server keeps the whole chunk, padding included"
        );
    }

    #[test]
    fn multi_segment_round_trip() {
        let report: Vec<u8> = (0..700u32).map(|i| (i % 251) as u8).collect();
        let segs = split(&report, 320, SEGMENT_RECV_ID);
        assert_eq!(segs.len(), 3);
        let mut r = Reassembler::new();
        assert_eq!(r.feed(&segs[0]), Fed::Partial);
        assert_eq!(r.feed(&segs[1]), Fed::Partial);
        assert_eq!(r.feed(&segs[2]), Fed::Reassembled(report));
        assert!(matches!(
            r.feed(&[0x73, 0, 0, 0, 0x40, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            Fed::Whole(_)
        ));
    }

    mod hex {
        pub fn decode(s: &str) -> Vec<u8> {
            (0..s.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
                .collect()
        }
    }
}
