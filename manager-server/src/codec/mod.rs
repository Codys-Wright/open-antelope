//! The binary side: Antelope "reports" (the code-10 payload) and the
//! `PCIe` control-message wrapper `/dev/galaxyN` speaks.
//!
//! Layers, outermost first (notes/2026-12-14_device-protocol.md):
//!
//! ```text
//! PCIe message   {magic "PCIe", total length, code 10, status} + report   (pcie)
//! segment        {0x1f75, chunk+16, total, offset} + chunk (dev->host)     (segment)
//! report         {report_id, length, ext2, ext3} + contents                (report)
//! payload        {payload_id:6, nparams:2} [nbytes] + bit-packed fields    (report, layout)
//! ```

pub mod layout;
pub mod report;
pub mod segment;

pub use report::{Factory, Header, Request, Route};

/// Kext control-message wrapper (`/dev/galaxyN` read/write unit).
pub mod pcie {
    pub const MAGIC: u32 = 0x6549_4350; // "PCIe"
    pub const CODE_CPANEL: u32 = 10;
    pub const HEADER_LEN: usize = 16;
    /// Largest message the driver accepts (header included).
    pub const MAX_MESSAGE: usize = 0x500;

    /// Wrap a report in a code-10 message (status 0).
    pub fn wrap(report: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER_LEN + report.len());
        for w in [MAGIC, (HEADER_LEN + report.len()) as u32, CODE_CPANEL, 0] {
            out.extend_from_slice(&w.to_le_bytes());
        }
        out.extend_from_slice(report);
        out
    }

    /// `(code, status, report)` of a received message.
    pub fn unwrap(msg: &[u8]) -> Option<(u32, u32, &[u8])> {
        if msg.len() < HEADER_LEN {
            return None;
        }
        let w = |i: usize| u32::from_le_bytes(msg[i * 4..i * 4 + 4].try_into().unwrap());
        let (magic, len) = (w(0), w(1) as usize);
        if magic != MAGIC || len < HEADER_LEN || len > msg.len() {
            return None;
        }
        Some((w(2), w(3), &msg[HEADER_LEN..len]))
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn wrap_unwrap() {
            let rep = [0x74, 0, 0, 0, 0x10, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
            let m = super::wrap(&rep);
            assert_eq!(&m[..4], b"PCIe");
            assert_eq!(m.len(), 32);
            assert_eq!(super::unwrap(&m), Some((10, 0, &rep[..])));
            assert_eq!(super::unwrap(&m[..20]), None);
        }
    }
}
