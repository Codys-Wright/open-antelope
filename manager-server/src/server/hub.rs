//! Connected clients and their outgoing queues.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
use tracing::debug;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    Admin,
    Control,
}

struct Entry {
    peer: SocketAddr,
    service: Service,
    tx: mpsc::Sender<Arc<str>>,
}

/// Queue depth per client. Antelope counts a client with more than 16
/// queued messages as "bad"; we drop broadcast messages instead.
const QUEUE: usize = 128;

#[derive(Default)]
pub struct Hub {
    next: AtomicU64,
    clients: Mutex<HashMap<u64, Entry>>,
}

impl Hub {
    /// Register a client; the receiver closes when it is removed.
    pub fn add(&self, peer: SocketAddr, service: Service) -> (u64, mpsc::Receiver<Arc<str>>) {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel(QUEUE);
        self.clients
            .lock()
            .unwrap()
            .insert(id, Entry { peer, service, tx });
        (id, rx)
    }

    pub fn remove(&self, id: u64) {
        self.clients.lock().unwrap().remove(&id);
    }

    /// A reply for one client (waits for queue space).
    pub async fn send_to(&self, id: u64, msg: Arc<str>) {
        let tx = self.clients.lock().unwrap().get(&id).map(|e| e.tx.clone());
        if let Some(tx) = tx {
            let _ = tx.send(msg).await;
        }
    }

    /// Every client of `service` except `but` (dropped for slow clients).
    pub fn broadcast(&self, service: Service, but: Option<u64>, msg: Arc<str>) {
        for (id, e) in self.clients.lock().unwrap().iter() {
            if e.service == service && Some(*id) != but && e.tx.try_send(Arc::clone(&msg)).is_err()
            {
                debug!(peer = %e.peer, "client queue full; dropped a message");
            }
        }
    }

    /// Disconnect every client `keep` rejects.
    pub fn retain(&self, keep: impl Fn(SocketAddr) -> bool) {
        self.clients.lock().unwrap().retain(|_, e| keep(e.peer));
    }

    pub fn peers(&self, service: Service) -> Vec<SocketAddr> {
        let mut v: Vec<SocketAddr> = self
            .clients
            .lock()
            .unwrap()
            .values()
            .filter(|e| e.service == service)
            .map(|e| e.peer)
            .collect();
        v.sort();
        v
    }
}
