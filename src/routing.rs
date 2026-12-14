use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    num::NonZeroU32,
    sync::{
        Arc, Weak,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

use governor::{DefaultKeyedRateLimiter, Quota};
use parking_lot::Mutex;
use tokio::sync::{mpsc, oneshot};

use crate::{
    AgentStream, bedrock, config::Limits, contract::Transport, metrics::Refusal, shaping::Bucket,
    token::Grant,
};

#[derive(Debug)]
pub enum SessionEvent {
    Incoming {
        connection_id: String,
        client: SocketAddr,
        transport: Transport,
    },
    TakenOver,
}

/// What every connection to one Public Address shares, whichever agent session carried it.
pub struct Address {
    players: AtomicUsize,
    pub bucket: Bucket,
}

pub struct PlayerSlot(Arc<Address>);

impl Drop for PlayerSlot {
    fn drop(&mut self) {
        self.0.players.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct Request {
    pub connection_id: String,
    pub agent: oneshot::Receiver<AgentStream>,
    pub address: Arc<Address>,
    pub slot: Option<PlayerSlot>,
}

/// What another server already holds: its Public Address, or the Bedrock Relay Port in the grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressInUse {
    Address,
    BedrockPort(u16),
}

struct Route {
    session: u64,
    sub: String,
    events: mpsc::UnboundedSender<SessionEvent>,
    address: Arc<Address>,
    /// The Bedrock Relay Port the grant names, claimed at register, before the socket is bound.
    bedrock_claim: Option<u16>,
    /// Closed with the route: the UDP port lives exactly as long as its session.
    bedrock: Option<bedrock::Port>,
}

struct Pending {
    session: u64,
    agent: oneshot::Sender<AgentStream>,
}

#[derive(Default)]
struct State {
    routes: HashMap<String, Route>,
    pending: HashMap<String, Pending>,
    addresses: HashMap<String, Weak<Address>>,
}

pub struct RoutingTable {
    state: Mutex<State>,
    next_session: AtomicU64,
    connection_limiter: Limiter,
    hello_limiter: Limiter,
    bedrock_flow_limiter: Limiter,
    bedrock_pong_limiter: Limiter,
    players_per_address: usize,
    mbit_per_address: f64,
}

impl RoutingTable {
    pub fn new(limits: &Limits) -> Self {
        RoutingTable {
            state: Mutex::default(),
            next_session: AtomicU64::new(0),
            connection_limiter: Limiter::per_minute(limits.connections_per_minute),
            hello_limiter: Limiter::per_minute(limits.hellos_per_minute),
            bedrock_flow_limiter: Limiter::per_minute(limits.bedrock_flows_per_minute),
            bedrock_pong_limiter: Limiter::per_minute(limits.bedrock_pongs_per_minute),
            players_per_address: limits.players_per_address,
            mbit_per_address: limits.mbit_per_address,
        }
    }

    pub fn allow_connection(&self, ip: IpAddr) -> bool {
        self.connection_limiter.allow(ip)
    }

    pub fn allow_hello(&self, ip: IpAddr) -> bool {
        self.hello_limiter.allow(ip)
    }

    pub fn allow_bedrock_flow(&self, ip: IpAddr) -> bool {
        self.bedrock_flow_limiter.allow(ip)
    }

    pub fn allow_bedrock_pong(&self, ip: IpAddr) -> bool {
        self.bedrock_pong_limiter.allow(ip)
    }

    pub fn active_addresses(&self) -> usize {
        self.state.lock().routes.len()
    }

    pub fn active_players(&self) -> usize {
        self.state
            .lock()
            .addresses
            .values()
            .filter_map(Weak::upgrade)
            .map(|address| address.players.load(Ordering::SeqCst))
            .sum()
    }

    /// Routes `grant.address` to a new session. The same server replaces its previous session and
    /// inherits its Bedrock port when the grant names the same one, so the port is never released
    /// and bound again; another server holding the address, or the grant's Bedrock port, is refused.
    pub fn register(self: &Arc<Self>, grant: &Grant) -> Result<RoutingHandle, AddressInUse> {
        let mut state = self.state.lock();
        if let Some(port) = grant.bedrock_port
            && state
                .routes
                .values()
                .any(|route| route.sub != grant.sub && route.bedrock_claim == Some(port))
        {
            return Err(AddressInUse::BedrockPort(port));
        }
        let mut bedrock = None;
        if let Some(current) = state.routes.get_mut(&grant.address) {
            if current.sub != grant.sub {
                return Err(AddressInUse::Address);
            }
            let _ = current.events.send(SessionEvent::TakenOver);
            bedrock = current
                .bedrock
                .take_if(|port| Some(port.number) == grant.bedrock_port);
        }
        let session = self.next_session.fetch_add(1, Ordering::SeqCst);
        let (events, receiver) = mpsc::unbounded_channel();
        let address = self.address(&mut state, &grant.address);
        state.routes.insert(
            grant.address.clone(),
            Route {
                session,
                sub: grant.sub.clone(),
                events,
                address,
                bedrock_claim: grant.bedrock_port,
                bedrock,
            },
        );
        Ok(RoutingHandle {
            table: self.clone(),
            session,
            address: grant.address.clone(),
            events: receiver,
        })
    }

    /// Announces a player to the agent routing `address`; its stream arrives on `Request::agent`.
    pub fn request(
        &self,
        address: &str,
        client: SocketAddr,
        login: bool,
        transport: Transport,
    ) -> Result<Request, Refusal> {
        let mut state = self.state.lock();
        let State {
            routes, pending, ..
        } = &mut *state;
        let route = routes.get(address).ok_or(Refusal::Offline)?;
        let slot = if login {
            Some(self.claim_player(&route.address).ok_or(Refusal::Full)?)
        } else {
            None
        };
        let connection_id = format!("{:032x}", rand::random::<u128>());
        route
            .events
            .send(SessionEvent::Incoming {
                connection_id: connection_id.clone(),
                client,
                transport,
            })
            .map_err(|_| Refusal::Offline)?;
        let (sender, receiver) = oneshot::channel();
        pending.insert(
            connection_id.clone(),
            Pending {
                session: route.session,
                agent: sender,
            },
        );
        Ok(Request {
            connection_id,
            agent: receiver,
            address: route.address.clone(),
            slot,
        })
    }

    /// Single use: a connection id is gone once attached or forgotten.
    pub fn attach(&self, connection_id: &str) -> Option<oneshot::Sender<AgentStream>> {
        let pending = self.state.lock().pending.remove(connection_id)?;
        Some(pending.agent)
    }

    pub fn forget(&self, connection_id: &str) {
        self.state.lock().pending.remove(connection_id);
    }

    pub fn claim_player(&self, address: &Arc<Address>) -> Option<PlayerSlot> {
        address
            .players
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |players| {
                (players < self.players_per_address).then_some(players + 1)
            })
            .ok()
            .map(|_| PlayerSlot(address.clone()))
    }

    fn address(&self, state: &mut State, address: &str) -> Arc<Address> {
        if let Some(existing) = state.addresses.get(address).and_then(Weak::upgrade) {
            return existing;
        }
        let created = Arc::new(Address {
            players: AtomicUsize::new(0),
            bucket: Bucket::new(self.mbit_per_address),
        });
        state
            .addresses
            .insert(address.to_string(), Arc::downgrade(&created));
        created
    }
}

/// A per-IP rate limit. Every source it has seen holds a key until its budget is full again, so a
/// flood of spoofed sources costs memory only for as long as a fresh source's budget takes to refill.
struct Limiter {
    keyed: DefaultKeyedRateLimiter<IpAddr>,
    checks: AtomicU64,
}

/// Pruning scans every key, so it runs once per this many checks rather than on each one.
const PRUNE_EVERY: u64 = 1024;

impl Limiter {
    fn per_minute(quota: NonZeroU32) -> Self {
        Self {
            keyed: DefaultKeyedRateLimiter::dashmap(Quota::per_minute(quota)),
            checks: AtomicU64::new(0),
        }
    }

    fn allow(&self, ip: IpAddr) -> bool {
        let allowed = self.keyed.check_key(&limit_key(ip)).is_ok();
        if self
            .checks
            .fetch_add(1, Ordering::Relaxed)
            .is_multiple_of(PRUNE_EVERY)
        {
            self.keyed.retain_recent();
        }
        allowed
    }
}

/// One budget per IPv4 address and per IPv6 /64, the block one subscriber usually holds.
pub fn limit_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6((u128::from(v6) & !u128::from(u64::MAX)).into()),
        v4 => v4,
    }
}

/// One agent session's hold on its address; dropping it removes the route if still its own.
pub struct RoutingHandle {
    table: Arc<RoutingTable>,
    session: u64,
    address: String,
    events: mpsc::UnboundedReceiver<SessionEvent>,
}

impl RoutingHandle {
    pub async fn next(&mut self) -> Option<SessionEvent> {
        self.events.recv().await
    }

    /// The Bedrock port this session holds, e.g. one inherited from the session it took over.
    pub fn bedrock_port(&self) -> Option<u16> {
        let state = self.table.state.lock();
        let route = state.routes.get(&self.address)?;
        (route.session == self.session)
            .then(|| route.bedrock.as_ref().map(|port| port.number))
            .flatten()
    }

    /// Gives the route its Bedrock port; a session already taken over drops it, closing it.
    pub fn hold_bedrock(&self, port: bedrock::Port) {
        let mut state = self.table.state.lock();
        if let Some(route) = state.routes.get_mut(&self.address)
            && route.session == self.session
        {
            route.bedrock = Some(port);
        }
    }
}

impl Drop for RoutingHandle {
    fn drop(&mut self) {
        let mut state = self.table.state.lock();
        if state
            .routes
            .get(&self.address)
            .is_some_and(|route| route.session == self.session)
        {
            state.routes.remove(&self.address);
        }
        state
            .pending
            .retain(|_, pending| pending.session != self.session);
        state
            .addresses
            .retain(|_, address| address.strong_count() > 0);
    }
}

#[cfg(test)]
mod tests {
    use std::{net::Ipv4Addr, time::Duration};

    use super::*;

    #[test]
    fn a_flood_of_distinct_sources_does_not_grow_a_limiter_without_bound() {
        // One check per source, and a budget that refills in a millisecond.
        let limiter = Limiter::per_minute(NonZeroU32::new(60_000).unwrap());
        for n in 0..10 * PRUNE_EVERY as u32 {
            limiter.allow(IpAddr::V4(Ipv4Addr::from(n)));
            if n.is_multiple_of(256) {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        let keys = limiter.keyed.len();
        assert!(keys <= 2 * PRUNE_EVERY as usize, "{keys} keys");
    }

    #[test]
    fn ipv6_sources_share_a_budget_per_64() {
        let a: IpAddr = "2001:db8:1:2:aaaa::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:bbbb::2".parse().unwrap();
        let other: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        assert_eq!(limit_key(a), limit_key(b));
        assert_ne!(limit_key(a), limit_key(other));
    }
}
