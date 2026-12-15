//! Safety layer between clients and the device.
//!
//! - **Deny-list** of `get_*` selectors (`0x74`, `ext2`, `ext3`) that must
//!   never reach the device. [`KNOWN_WEDGE_GETS`] is always on: `ext2 11,
//!   ext3 0` (`get_preamps_links`; also a `get_mixer_links` sent with an
//!   `ext3 0` override) wedged the Galaxy 32's report engine until a power
//!   cycle (2026-12-14). Denied reads are answered locally with zeros.
//! - **Selector log**: every request a client makes, with the header that
//!   would go out and the verdict, as JSON lines.
//! - **Circuit breaker**: after N consecutive reply timeouts the device is
//!   treated as not answering and nothing more is forwarded until restart
//!   (no retry loops against a wedged device).

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;
use tracing::error;

use crate::codec::report::ID_GET;
use crate::codec::Header;

/// `(ext2, ext3)` of `0x74` gets that are never forwarded, whatever the
/// flags say.
pub const KNOWN_WEDGE_GETS: &[(u32, u32)] = &[(11, 0)];

/// Whether a raw report is a known-wedge get. Backends check this as the
/// last line before the device node.
pub fn is_known_wedge(report: &[u8]) -> bool {
    Header::parse(report).is_some_and(|h| {
        h.id == ID_GET && KNOWN_WEDGE_GETS.contains(&(h.ext2, h.ext3))
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Forwarded,
    DeniedGet,
    RefusedWrite,
    RefusedNeverForward,
    Local,
    Tripped,
}

impl Verdict {
    fn as_str(self) -> &'static str {
        match self {
            Verdict::Forwarded => "forwarded",
            Verdict::DeniedGet => "denied-get",
            Verdict::RefusedWrite => "refused-write",
            Verdict::RefusedNeverForward => "refused-never-forward",
            Verdict::Local => "local",
            Verdict::Tripped => "tripped",
        }
    }
}

#[derive(Debug, Clone)]
pub struct GuardConfig {
    /// Extra `(ext2, ext3)` gets to deny, on top of [`KNOWN_WEDGE_GETS`].
    pub deny_gets: Vec<(u32, u32)>,
    /// Consecutive reply timeouts before the breaker trips (0 = never).
    pub trip_after: u32,
}

impl Default for GuardConfig {
    fn default() -> Self {
        Self {
            deny_gets: Vec::new(),
            trip_after: 2,
        }
    }
}

pub struct Guard {
    cfg: GuardConfig,
    log: Option<Mutex<File>>,
    /// `(name, report_id, ext2, ext3, verdict)` -> count.
    seen: Mutex<BTreeMap<(String, u32, u32, u32, &'static str), u64>>,
    timeouts: AtomicU32,
    tripped: AtomicBool,
}

impl Guard {
    pub fn new(cfg: GuardConfig, log_path: Option<&Path>) -> std::io::Result<Guard> {
        let log = match log_path {
            Some(p) => Some(Mutex::new(
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(p)?,
            )),
            None => None,
        };
        Ok(Guard {
            cfg,
            log,
            seen: Mutex::new(BTreeMap::new()),
            timeouts: AtomicU32::new(0),
            tripped: AtomicBool::new(false),
        })
    }

    /// Whether a get with this header is denied.
    pub fn denies(&self, h: &Header) -> bool {
        h.id == ID_GET
            && (KNOWN_WEDGE_GETS.contains(&(h.ext2, h.ext3))
                || self.cfg.deny_gets.contains(&(h.ext2, h.ext3)))
    }

    pub fn tripped(&self) -> bool {
        self.tripped.load(Ordering::SeqCst)
    }

    pub fn note_reply(&self) {
        self.timeouts.store(0, Ordering::SeqCst);
    }

    pub fn note_timeout(&self, name: &str) {
        let n = self.timeouts.fetch_add(1, Ordering::SeqCst) + 1;
        if self.cfg.trip_after > 0 && n >= self.cfg.trip_after && !self.tripped.swap(true, Ordering::SeqCst) {
            error!(
                name,
                consecutive_timeouts = n,
                "device is not answering: circuit breaker TRIPPED, nothing more is forwarded until restart"
            );
        }
    }

    /// Record one client request.
    pub fn record(&self, name: &str, h: &Header, verdict: Verdict) {
        *self
            .seen
            .lock()
            .unwrap()
            .entry((name.to_owned(), h.id, h.ext2, h.ext3, verdict.as_str()))
            .or_default() += 1;
        if let Some(log) = &self.log {
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            let line = json!({
                "ts": ts, "name": name, "report_id": format!("{:#x}", h.id),
                "ext2": h.ext2, "ext3": h.ext3, "len": h.length, "verdict": verdict.as_str(),
            });
            let _ = writeln!(log.lock().unwrap(), "{line}");
        }
    }

    /// Distinct selectors seen so far, with counts.
    pub fn summary(&self) -> Vec<(String, u32, u32, u32, &'static str, u64)> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|((n, id, e2, e3, v), c)| (n.clone(), *id, *e2, *e3, *v, *c))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(ext2: u32, ext3: u32) -> Header {
        Header { id: ID_GET, length: 16, ext2, ext3 }
    }

    #[test]
    fn known_wedge_always_denied() {
        let g = Guard::new(GuardConfig::default(), None).unwrap();
        assert!(g.denies(&get(11, 0)));
        assert!(!g.denies(&get(11, 3)));
        assert!(!g.denies(&Header { id: 0x70, length: 16, ext2: 11, ext3: 0 }));
        assert!(is_known_wedge(&get(11, 0).to_bytes()));
    }

    #[test]
    fn extra_deny_and_breaker() {
        let g = Guard::new(
            GuardConfig { deny_gets: vec![(4, 1)], trip_after: 2 },
            None,
        )
        .unwrap();
        assert!(g.denies(&get(4, 1)));
        g.note_timeout("x");
        g.note_reply();
        g.note_timeout("x");
        assert!(!g.tripped());
        g.note_timeout("x");
        assert!(g.tripped());
    }
}
