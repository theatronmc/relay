use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap},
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
/// budget. Past the total, a pending connection makes room instead, so sources that fill the total
/// cannot lock everyone else out. It is taken from the source holding the most, oldest first, so a
/// flood evicts itself before a source with a single connection; a connection handed off holds no
/// ticket and is never touched. Admitting and releasing cost O(log n) in the pending connections.
pub struct Admission {
    per_ip: usize,
    total: usize,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    next: u64,
    total: usize,
    /// Each source's pending connections by admission order; only sources holding one.
    sources: HashMap<IpAddr, BTreeMap<u64, CancellationToken>>,
    /// Every source by (pending count, oldest first): the last one is the next to give way.
    ranked: BTreeSet<(usize, Reverse<u64>, IpAddr)>,
}

/// One admitted connection; dropping it frees its place.
pub struct Ticket {
    admission: Arc<Admission>,
    key: IpAddr,
    id: u64,
    evict: CancellationToken,
}

pub struct Admitted {
    pub ticket: Ticket,
    /// A pending connection was evicted to make room.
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
        if state.sources.get(&key).map_or(0, BTreeMap::len) >= self.per_ip {
            return None;
        }
        let evicted = state.total >= self.total && state.evict_one();
        let id = state.next;
        state.next += 1;
        let evict = CancellationToken::new();
        state.update(key, |pending| {
            pending.insert(id, evict.clone());
        });
        Some(Admitted {
            ticket: Ticket {
                admission: self.clone(),
                key,
                id,
                evict,
            },
            evicted,
        })
    }

    pub fn held(&self) -> usize {
        self.state.lock().total
    }
}

impl State {
    /// Applies `change` to `key`'s pending connections, keeping the ranking and total in step.
    fn update(&mut self, key: IpAddr, change: impl FnOnce(&mut BTreeMap<u64, CancellationToken>)) {
        let pending = self.sources.entry(key).or_default();
        let before = rank(pending);
        change(pending);
        let after = rank(pending);
        self.total = self.total + after.0 - before.0;
        if pending.is_empty() {
            self.sources.remove(&key);
        }
        self.ranked.remove(&(before.0, before.1, key));
        if after.0 > 0 {
            self.ranked.insert((after.0, after.1, key));
        }
    }

    fn evict_one(&mut self) -> bool {
        let Some(&(_, _, key)) = self.ranked.last() else {
            return false;
        };
        self.update(key, |pending| {
            if let Some((_, evict)) = pending.pop_first() {
                evict.cancel();
            }
        });
        true
    }

    /// False when `id` is no longer pending: it was evicted.
    fn release(&mut self, key: IpAddr, id: u64) -> bool {
        let mut released = false;
        self.update(key, |pending| released = pending.remove(&id).is_some());
        released
    }
}

fn rank(pending: &BTreeMap<u64, CancellationToken>) -> (usize, Reverse<u64>) {
    let oldest = pending.keys().next().copied().unwrap_or(u64::MAX);
    (pending.len(), Reverse(oldest))
}

impl Ticket {
    /// Cancelled when the connection is evicted; its task should then end, closing it.
    pub fn eviction(&self) -> CancellationToken {
        self.evict.clone()
    }

    /// Leaves the pending set for good, unless the connection was evicted first: then it must not
    /// be handed off.
    pub fn claim(self) -> bool {
        self.admission.state.lock().release(self.key, self.id)
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.admission.state.lock().release(self.key, self.id);
    }
}
