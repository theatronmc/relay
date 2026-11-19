//! Bedrock through the relay. RakNet carries no hostname, so a session whose token
//! names a Bedrock Relay Port gets that UDP port for itself: the port is the route. Each source
//! address is a flow, announced with `incoming{transport:"bedrock"}`; the agent attaches one TLS
//! connection per flow and the datagrams travel over it framed (`contract::encode_datagram`).

use std::{
    collections::HashMap,
    io::ErrorKind,
    net::SocketAddr,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use log::{debug, error, info};
use parking_lot::Mutex;
use tokio::{
    io::AsyncWriteExt,
    net::UdpSocket,
    sync::mpsc::{self, error::TrySendError},
    task::JoinSet,
    time::{Instant, sleep, sleep_until, timeout},
};
use tokio_util::task::AbortOnDropHandle;

use crate::{
    AgentStream, Shared,
    contract::{
        self, INCOMING_TIMEOUT, MAX_DATAGRAM_BYTES, Transport, encode_datagram, read_datagram,
    },
    metrics::{BedrockRefusal, Direction, Refusal},
    routing::{Address, PlayerSlot, Request},
    token::Grant,
};

/// Datagrams a flow holds for its agent, before the attach and while the agent is slow. Past it
/// they are dropped, as a full network queue would drop them; RakNet resends what matters.
const QUEUE: usize = 32;
/// Concurrent flows on one port. Every flow costs the host's launcher a TLS attach, and a UDP source
/// is cheap to spoof, so rotating addresses must not open attaches without bound. Well above what a
/// few friends' clients and their server lists need.
const MAX_FLOWS: usize = 64;
/// A takeover hands the port over without releasing it, but a session that closed just before
/// the next hello may still be releasing its socket.
const BIND_ATTEMPTS: u32 = 20;
const BIND_RETRY: Duration = Duration::from_millis(50);

/// RakNet's offline message magic.
const MAGIC: [u8; 16] = [
    0x00, 0xff, 0xff, 0x00, 0xfe, 0xfe, 0xfe, 0xfe, 0xfd, 0xfd, 0xfd, 0xfd, 0x12, 0x34, 0x56, 0x78,
];

/// The RakNet offline messages a flow may start with; anything else from a stranger is dropped,
/// so a spoofed source cannot make the relay announce players.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Offline {
    /// Unconnected ping (`0x01`, `0x02`): the server list.
    Ping,
    /// Open connection request 1 (`0x05`): a player joining.
    OpenRequest,
}

impl Offline {
    fn of(datagram: &[u8]) -> Option<Self> {
        match datagram.first()? {
            0x01 | 0x02 if datagram.get(9..25) == Some(&MAGIC[..]) => Some(Self::Ping),
            0x05 if datagram.get(1..17) == Some(&MAGIC[..]) => Some(Self::OpenRequest),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Ping => "ping",
            Self::OpenRequest => "connect",
        }
    }
}

/// A bound Bedrock Relay Port. It lives in its session's route; dropping it closes the socket
/// and every flow on it.
pub struct Port {
    pub number: u16,
    _serving: AbortOnDropHandle<()>,
}

impl Port {
    /// Binds `number` on the Minecraft listener's IP. Another server's claim on the port was
    /// refused at register; a failure here (another program holds it) is logged and the session
    /// carries on for Java.
    pub async fn open(shared: &Arc<Shared>, number: u16, grant: &Grant) -> Option<Self> {
        let addr = SocketAddr::new(shared.config.listen.minecraft.ip(), number);
        let mut attempt = 1;
        let socket = loop {
            match UdpSocket::bind(addr).await {
                Ok(socket) => break socket,
                Err(e) if e.kind() == ErrorKind::AddrInUse && attempt < BIND_ATTEMPTS => {
                    attempt += 1;
                    sleep(BIND_RETRY).await;
                }
                Err(e) => {
                    error!(
                        "Bedrock port {addr} for server {} not bound, serving Java only: {e}",
                        grant.sub
                    );
                    return None;
                }
            }
        };
        info!("Bedrock port {addr} routes {}", grant.address);
        let flows = Flows {
            shared: shared.clone(),
            socket: Arc::new(socket),
            address: grant.address.as_str().into(),
            senders: HashMap::new(),
            tasks: JoinSet::new(),
        };
        Some(Self {
            number,
            _serving: AbortOnDropHandle::new(tokio::spawn(flows.serve())),
        })
    }
}

/// One port's flows, keyed by source address. Dropping it aborts them all.
struct Flows {
    shared: Arc<Shared>,
    socket: Arc<UdpSocket>,
    address: Arc<str>,
    senders: HashMap<SocketAddr, mpsc::Sender<Vec<u8>>>,
    tasks: JoinSet<SocketAddr>,
}

impl Flows {
    async fn serve(mut self) {
        // One byte over the limit tells a datagram the framing cannot carry from one it can.
        let mut buf = vec![0; MAX_DATAGRAM_BYTES + 1];
        loop {
            tokio::select! {
                received = self.socket.recv_from(&mut buf) => match received {
                    Ok((len, peer)) if len <= MAX_DATAGRAM_BYTES => self.datagram(peer, &buf[..len]),
                    Ok(_) => {}
                    Err(e) => debug!("Bedrock port for {} failed a receive: {e}", self.address),
                },
                Some(Ok(peer)) = self.tasks.join_next() => {
                    if self.senders.get(&peer).is_some_and(mpsc::Sender::is_closed) {
                        self.senders.remove(&peer);
                    }
                }
            }
        }
    }

    fn datagram(&mut self, peer: SocketAddr, datagram: &[u8]) {
        let table = &self.shared.table;
        let offline = Offline::of(datagram);
        if offline == Some(Offline::Ping) && !table.allow_bedrock_pong(peer.ip()) {
            return self.refuse(peer, BedrockRefusal::RateLimited);
        }
        if let Some(sender) = self.senders.get(&peer) {
            match sender.try_send(datagram.to_vec()) {
                Ok(()) | Err(TrySendError::Full(_)) => return,
                Err(TrySendError::Closed(_)) => {
                    self.senders.remove(&peer);
                }
            }
        }
        let Some(offline) = offline else {
            return self.refuse(peer, BedrockRefusal::NotRaknet);
        };
        if self.senders.len() >= MAX_FLOWS {
            return self.refuse(peer, BedrockRefusal::FlowCap);
        }
        if !table.allow_bedrock_flow(peer.ip()) {
            return self.refuse(peer, BedrockRefusal::RateLimited);
        }
        let login = offline == Offline::OpenRequest;
        let request = match table.request(&self.address, peer, login, Transport::Bedrock) {
            Ok(request) => request,
            Err(Refusal::Full) => return self.refuse(peer, BedrockRefusal::PlayerCap),
            // The session is closing, and this port with it.
            Err(_) => return,
        };
        let (sender, datagrams) = mpsc::channel(QUEUE);
        let _ = sender.try_send(datagram.to_vec());
        self.senders.insert(peer, sender);
        let flow = Flow {
            shared: self.shared.clone(),
            socket: self.socket.clone(),
            address: self.address.clone(),
            peer,
        };
        self.tasks.spawn(flow.run(request, datagrams, offline));
    }

    /// Dropped datagrams are counted, not logged at `info`: a spoofed flood would fill the log.
    fn refuse(&self, peer: SocketAddr, refusal: BedrockRefusal) {
        debug!(
            "bedrock {peer} address={} dropped: {refusal:?}",
            self.address
        );
        self.shared.metrics.bedrock_refused(refusal);
    }
}

/// One player's datagrams, from its first offline message until idle or its attach closes.
struct Flow {
    shared: Arc<Shared>,
    socket: Arc<UdpSocket>,
    address: Arc<str>,
    peer: SocketAddr,
}

impl Flow {
    /// Returns its peer, so the port can forget it.
    async fn run(
        self,
        request: Request,
        mut datagrams: mpsc::Receiver<Vec<u8>>,
        first: Offline,
    ) -> SocketAddr {
        let shared = &self.shared;
        let _active = shared.metrics.bedrock_flow();
        let attached = match timeout(INCOMING_TIMEOUT, request.agent).await {
            Ok(Ok(agent)) => Ok(agent),
            Ok(Err(_)) => Err(Refusal::Offline),
            Err(_) => {
                shared.table.forget(&request.connection_id);
                Err(Refusal::AttachTimeout)
            }
        };
        let outcome = attached
            .as_ref()
            .map_or_else(|refusal| refusal.label(), |_| "routed");
        info!(
            "bedrock {} address={} intent={} {outcome}",
            self.peer,
            self.address,
            first.label()
        );
        if let Ok(agent) = attached {
            self.pipe(agent, &request.address, request.slot, &mut datagrams)
                .await;
        }
        self.peer
    }

    async fn pipe(
        &self,
        agent: AgentStream,
        target: &Arc<Address>,
        mut slot: Option<PlayerSlot>,
        datagrams: &mut mpsc::Receiver<Vec<u8>>,
    ) {
        let shared = &*self.shared;
        let idle = shared.config.limits.bedrock_flow_idle();
        let last_traffic = Mutex::new(Instant::now());
        let (mut from_agent, mut to_agent) = tokio::io::split(agent);
        let upstream = async {
            while let Some(datagram) = datagrams.recv().await {
                *last_traffic.lock() = Instant::now();
                // A flow holds a player slot from its first join attempt; pings alone never do.
                if slot.is_none() && Offline::of(&datagram) == Some(Offline::OpenRequest) {
                    slot = shared.table.claim_player(target);
                    if slot.is_none() {
                        shared.metrics.bedrock_refused(BedrockRefusal::PlayerCap);
                        continue;
                    }
                }
                let Some(frame) = encode_datagram(&datagram) else {
                    continue;
                };
                target.bucket.pay(datagram.len()).await;
                to_agent.write_all(&frame).await?;
                to_agent.flush().await?;
                shared
                    .metrics
                    .bedrock_bytes(Direction::PlayerToAgent)
                    .fetch_add(datagram.len() as u64, Ordering::Relaxed);
            }
            Ok::<_, std::io::Error>(())
        };
        // An oversized length or a closed attach ends it; a failed UDP send is a lost datagram.
        let downstream = async {
            while let Ok(datagram) = read_datagram(&mut from_agent).await {
                *last_traffic.lock() = Instant::now();
                target.bucket.pay(datagram.len()).await;
                let _ = self.socket.send_to(&datagram, self.peer).await;
                shared
                    .metrics
                    .bedrock_bytes(Direction::AgentToPlayer)
                    .fetch_add(datagram.len() as u64, Ordering::Relaxed);
            }
        };
        let idle_watch = async {
            loop {
                let deadline = *last_traffic.lock() + idle;
                if Instant::now() >= deadline {
                    return;
                }
                sleep_until(deadline).await;
            }
        };
        tokio::select! {
            _ = upstream => {}
            () = downstream => {}
            () = idle_watch => debug!("bedrock {} address={} idle", self.peer, self.address),
        }
        let _ = contract::shutdown(&mut to_agent).await;
    }
}
