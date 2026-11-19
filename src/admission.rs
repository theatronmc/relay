use std::{collections::HashMap, net::IpAddr, sync::Arc};

use parking_lot::Mutex;

use crate::routing::limit_key;

/// Caps the connections a listener holds before they prove themselves, per source IP (IPv6 per
/// /64) and in total. A rate limit alone does not bound them: a client that sends nothing holds
/// its connection until the timeout.
pub struct Admission {
    per_ip: usize,
    total: usize,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    total: usize,
    /// Only sources holding a ticket, so it never outgrows `total`.
    per_ip: HashMap<IpAddr, usize>,
}

#[derive(Clone, Copy, Debug)]
pub enum Full {
    PerIp,
    Total,
}

/// One admitted connection; dropping it frees its place.
pub struct Ticket {
    admission: Arc<Admission>,
    key: IpAddr,
}

impl Admission {
    pub fn new(per_ip: usize, total: usize) -> Arc<Self> {
        Arc::new(Self {
            per_ip,
            total,
            state: Mutex::default(),
        })
    }

    pub fn admit(self: &Arc<Self>, ip: IpAddr) -> Result<Ticket, Full> {
        let key = limit_key(ip);
        let mut state = self.state.lock();
        if state.total >= self.total {
            return Err(Full::Total);
        }
        if state.per_ip.get(&key).copied().unwrap_or(0) >= self.per_ip {
            return Err(Full::PerIp);
        }
        *state.per_ip.entry(key).or_default() += 1;
        state.total += 1;
        Ok(Ticket {
            admission: self.clone(),
            key,
        })
    }

    pub fn held(&self) -> usize {
        self.state.lock().total
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut state = self.admission.state.lock();
        state.total -= 1;
        if let Some(held) = state.per_ip.get_mut(&self.key) {
            *held -= 1;
            if *held == 0 {
                state.per_ip.remove(&self.key);
            }
        }
    }
}
