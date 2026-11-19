use std::{
    collections::{BTreeMap, HashMap},
    net::IpAddr,
    num::NonZeroUsize,
    sync::Arc,
};

use parking_lot::Mutex;
use tokio_util::sync::CancellationToken;

use crate::routing::limit_key;

/// Caps the connections a listener holds before they prove themselves. A rate limit alone does not
/// bound them: a client that sends nothing holds its connection until the timeout.
///
/// Past the per-IP cap (IPv4 address or IPv6 /64) a newcomer is refused: that is the source's own
/// budget. Past the total, the oldest pending connection makes room instead, so sources that fill
/// the total cannot lock everyone else out; a piped connection holds no ticket and is never touched.
pub struct Admission {
    per_ip: usize,
    total: usize,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    next: u64,
    /// By admission order, so the first entry is the oldest.
    pending: BTreeMap<u64, Pending>,
    /// Only sources holding a ticket, so it never outgrows `pending`.
    per_ip: HashMap<IpAddr, usize>,
}

struct Pending {
    key: IpAddr,
    evict: CancellationToken,
}

/// One admitted connection; dropping it frees its place.
pub struct Ticket {
    admission: Arc<Admission>,
    id: u64,
    evict: CancellationToken,
}

pub struct Admitted {
    pub ticket: Ticket,
    /// The oldest pending connection was evicted to make room.
    pub evicted: bool,
}

impl Admission {
    pub fn new(per_ip: NonZeroUsize, total: NonZeroUsize) -> Arc<Self> {
        Arc::new(Self {
            per_ip: per_ip.get(),
            total: total.get(),
            state: Mutex::default(),
        })
    }

    /// `None` when `ip` already holds its per-IP share.
    pub fn admit(self: &Arc<Self>, ip: IpAddr) -> Option<Admitted> {
        let key = limit_key(ip);
        let mut state = self.state.lock();
        if state.per_ip.get(&key).copied().unwrap_or(0) >= self.per_ip {
            return None;
        }
        let evicted = state.pending.len() >= self.total;
        if evicted && let Some((_, oldest)) = state.pending.pop_first() {
            state.release(oldest.key);
            oldest.evict.cancel();
        }
        let id = state.next;
        state.next += 1;
        let evict = CancellationToken::new();
        state.pending.insert(
            id,
            Pending {
                key,
                evict: evict.clone(),
            },
        );
        *state.per_ip.entry(key).or_default() += 1;
        Some(Admitted {
            ticket: Ticket {
                admission: self.clone(),
                id,
                evict,
            },
            evicted,
        })
    }

    pub fn held(&self) -> usize {
        self.state.lock().pending.len()
    }
}

impl State {
    fn release(&mut self, key: IpAddr) {
        if let Some(held) = self.per_ip.get_mut(&key) {
            *held -= 1;
            if *held == 0 {
                self.per_ip.remove(&key);
            }
        }
    }
}

impl Ticket {
    /// Cancelled when the connection is evicted; its task should then end, closing it.
    pub fn eviction(&self) -> CancellationToken {
        self.evict.clone()
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut state = self.admission.state.lock();
        if let Some(pending) = state.pending.remove(&self.id) {
            state.release(pending.key);
        }
    }
}
