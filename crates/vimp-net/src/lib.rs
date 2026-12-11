//! vimp's transport: UDP with a small reliability layer.
//!
//! - Three channels: [`Channel::Reliable`] (reliable, ordered, fragmented up to
//!   [`MAX_MESSAGE`]), [`Channel::Sequenced`] (unreliable, only newer than the last one
//!   delivered: player snapshots) and [`Channel::Unreliable`].
//! - Packet-level acks (latest sequence + 32-bit history) carried by every data packet;
//!   reliable messages are resent after an RTO derived from the measured round trip.
//! - Connection handshake with salts, heartbeats every 250 ms, a 10 s timeout ([`Host::set_timeout`]).
//! - Congestion control for the reliable channel: a window that starts small and grows with acks, so a
//!   big download (270 files) is paced instead of thrown at a socket that is read a few times a second.
//! - Out-of-band packets (`\xFF\xFF\xFF\xFF` + text, Quake/FiveM style) are handed to the
//!   application unchanged: `getinfo`, `rcon`, and the rendezvous protocol use them.
//!
//! One [`Host`] is either a server (accepts) or a client (connects); both are polled from
//! the owner's loop (`update`, `poll`, `send`, `flush`), never blocking.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

pub mod punch;

const MAGIC: [u8; 4] = *b"VMP1";
const OOB: [u8; 4] = [0xFF; 4];
const K_CONNECT: u8 = 1;
const K_ACCEPT: u8 = 2;
const K_DENY: u8 = 3;
const K_DATA: u8 = 4;
const K_DISCONNECT: u8 = 5;
const K_PUNCH: u8 = 6;

/// Largest UDP payload sent (below common path MTUs).
pub const MTU: usize = 1200;
/// Largest message on the reliable channel (fragmented).
pub const MAX_MESSAGE: usize = 1 << 20;
/// Largest message on the unreliable channels (one packet).
pub const MAX_UNRELIABLE: usize = MTU - 64;
const FRAGMENT: usize = 1024;

/// Encodes `items` as messages that each fit one unreliable packet: as many items a message as fit
/// ([`MAX_UNRELIABLE`]), measured by `encode`. A message over the limit is refused by `send` without a word:
/// twenty entity states (1202 bytes) were, and every car in a full batch stopped updating for the others
/// (2026-12-08). An item too big on its own is still returned alone (its send fails).
pub fn fit_unreliable<T>(items: &[T], encode: impl Fn(&[T]) -> Vec<u8>) -> Vec<Vec<u8>> {
    unreliable_runs(items, encode).into_iter().map(|(_, b)| b).collect()
}

/// As [`fit_unreliable`], with the items each message holds (a range of `items`).
pub fn unreliable_runs<T>(items: &[T], encode: impl Fn(&[T]) -> Vec<u8>) -> Vec<(std::ops::Range<usize>, Vec<u8>)> {
    let mut out = Vec::new();
    let mut at = 0;
    let mut rest = items;
    while !rest.is_empty() {
        let mut n = rest.len().min(64);
        let mut bytes = encode(&rest[..n]);
        while bytes.len() > MAX_UNRELIABLE && n > 1 {
            // Shrink in proportion, then by one, so the run is as long as fits.
            let guess = (n * MAX_UNRELIABLE / bytes.len()).clamp(1, n - 1);
            n = guess;
            bytes = encode(&rest[..n]);
            while bytes.len() <= MAX_UNRELIABLE && n < rest.len().min(64) {
                let more = encode(&rest[..n + 1]);
                if more.len() > MAX_UNRELIABLE {
                    break;
                }
                n += 1;
                bytes = more;
            }
        }
        out.push((at..at + n, bytes));
        at += n;
        rest = &rest[n..];
    }
    out
}
/// Reliable fragments in flight at once, at most; also the span of sequence numbers (from the oldest
/// unacked) the sender uses, so the receiver's window (twice this) always holds what is sent.
const WINDOW: usize = 512;
/// The congestion window starts here (fragments), grows by one per acked fragment up to [`WINDOW`], and
/// halves (not below [`CWND_MIN`]) when fragments time out. Start with about 32 KiB so a slow
/// receiver has a chance to drain its socket before the window grows.
const CWND_START: f32 = 32.0;
const CWND_MIN: f32 = 8.0;
/// Receive buffer asked of the OS (Windows' default 64 KiB drops a burst while the game is not reading).
#[cfg(windows)]
const RCVBUF: usize = 4 << 20;
/// A bare ack goes out from `update` after this many data packets were received without one (the ack
/// history is 32 packets: a host read a few times a second would otherwise leave most unacked).
const ACK_EVERY: u32 = 16;
/// Bytes queued for one peer before it is dropped (a peer that never acks).
const MAX_QUEUED: usize = 64 << 20;
const HEARTBEAT: Duration = Duration::from_millis(250);
pub const TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_RETRY: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Channel {
    Reliable = 0,
    Sequenced = 1,
    Unreliable = 2,
}

impl Channel {
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Reliable),
            1 => Some(Self::Sequenced),
            2 => Some(Self::Unreliable),
            _ => None,
        }
    }
}

pub type ConnId = u32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Connected(ConnId, SocketAddr),
    Message(ConnId, Channel, Vec<u8>),
    Disconnected(ConnId, String),
    /// An out-of-band packet (its `\xFF\xFF\xFF\xFF` prefix removed).
    Oob(SocketAddr, Vec<u8>),
}

/// `a` is after `b` in u16 sequence space.
pub fn seq_newer(a: u16, b: u16) -> bool {
    a != b && a.wrapping_sub(b) < 0x8000
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Connecting,
    Connected,
}

struct Pending {
    mseq: u64,
    more: bool,
    data: Vec<u8>,
    sent: Option<Instant>,
}

#[derive(Default, Clone, Copy, Debug)]
pub struct Stats {
    pub rtt_ms: f32,
    pub sent_packets: u64,
    pub recv_packets: u64,
    pub resent: u64,
    pub queued_reliable: usize,
}

struct Conn {
    id: ConnId,
    state: State,
    client_salt: u64,
    server_salt: u64,
    started: Instant,
    last_recv: Instant,
    last_send: Instant,
    last_connect_try: Instant,
    // Outgoing.
    next_seq: u16,
    rel_next: u64,
    rel_queue: VecDeque<Pending>,
    queued_bytes: usize,
    seq_next: u16,
    unrel_out: Vec<(Channel, u16, Vec<u8>)>,
    /// Packet seq -> (sent at, reliable mseqs it carried).
    in_flight: HashMap<u16, (Instant, Vec<u64>)>,
    // Incoming.
    remote_seq: u16,
    remote_bits: u32,
    have_remote: bool,
    need_ack: bool,
    rel_expect: u16,
    rel_buffer: BTreeMap<u16, (bool, Vec<u8>)>,
    partial: Vec<u8>,
    seq_last: Option<u16>,
    stats: Stats,
    srtt: f32,
    cwnd: f32,
    ssthresh: f32,
    last_loss: Instant,
    recv_since_ack: u32,
}

impl Conn {
    fn new(id: ConnId, state: State, client_salt: u64, server_salt: u64, now: Instant) -> Self {
        Self {
            id,
            state,
            client_salt,
            server_salt,
            started: now,
            last_recv: now,
            last_send: now - HEARTBEAT,
            last_connect_try: now - CONNECT_RETRY,
            // Zero in an initial header also means the peer has no ack to send yet.
            next_seq: 1,
            rel_next: 0,
            rel_queue: VecDeque::new(),
            queued_bytes: 0,
            seq_next: 0,
            unrel_out: Vec::new(),
            in_flight: HashMap::new(),
            remote_seq: 0,
            remote_bits: 0,
            have_remote: false,
            need_ack: false,
            rel_expect: 0,
            rel_buffer: BTreeMap::new(),
            partial: Vec::new(),
            seq_last: None,
            stats: Stats::default(),
            srtt: 100.0,
            cwnd: CWND_START,
            ssthresh: WINDOW as f32,
            last_loss: now,
            recv_since_ack: 0,
        }
    }

    fn session(&self) -> u64 {
        self.client_salt ^ self.server_salt.rotate_left(17)
    }

    fn rto(&self) -> Duration {
        Duration::from_millis((self.srtt * 2.0 + 30.0).clamp(80.0, 1500.0) as u64)
    }

    fn queue_reliable(&mut self, data: &[u8]) {
        let chunks: Vec<&[u8]> = if data.is_empty() { vec![&[][..]] } else { data.chunks(FRAGMENT).collect() };
        let n = chunks.len();
        for (i, c) in chunks.into_iter().enumerate() {
            let mseq = self.rel_next;
            self.rel_next += 1;
            self.queued_bytes += c.len();
            self.rel_queue.push_back(Pending { mseq, more: i + 1 < n, data: c.to_vec(), sent: None });
        }
    }

    /// Records a received packet seq for acking; false if it is a duplicate.
    fn note_remote(&mut self, seq: u16) -> bool {
        if !self.have_remote {
            self.have_remote = true;
            self.remote_seq = seq;
            self.remote_bits = 0;
            return true;
        }
        if seq_newer(seq, self.remote_seq) {
            let shift = u32::from(seq.wrapping_sub(self.remote_seq));
            self.remote_bits = if shift >= 33 { 0 } else { ((u64::from(self.remote_bits) << shift) | (1u64 << (shift - 1))) as u32 };
            self.remote_seq = seq;
            true
        } else {
            let back = u32::from(self.remote_seq.wrapping_sub(seq));
            if back == 0 || back > 32 {
                return back > 32; // too old to know: let the message layer dedupe
            }
            let bit = 1u32 << (back - 1);
            let fresh = self.remote_bits & bit == 0;
            self.remote_bits |= bit;
            fresh
        }
    }

    fn on_ack(&mut self, ack: u16, bits: u32, now: Instant) {
        let mut acked = vec![ack];
        for i in 0..32 {
            if bits & (1 << i) != 0 {
                acked.push(ack.wrapping_sub(i + 1));
            }
        }
        for seq in acked {
            if let Some((sent, mseqs)) = self.in_flight.remove(&seq) {
                let rtt = now.saturating_duration_since(sent).as_secs_f32() * 1000.0;
                self.srtt = self.srtt * 0.875 + rtt * 0.125;
                self.stats.rtt_ms = self.srtt;
                if !mseqs.is_empty() {
                    let before = self.rel_queue.len();
                    self.rel_queue.retain(|p| {
                        if mseqs.contains(&p.mseq) {
                            self.queued_bytes -= p.data.len();
                            return false;
                        }
                        true
                    });
                    for _ in self.rel_queue.len()..before {
                        // Count each fragment once, even if an original and its resend both arrive.
                        self.cwnd += if self.cwnd < self.ssthresh { 1.0 } else { 1.0 / self.cwnd };
                    }
                    self.cwnd = self.cwnd.min(WINDOW as f32);
                }
            }
        }
        // Forget packets too old to be acked any more.
        let cutoff = now - TIMEOUT;
        self.in_flight.retain(|_, (t, _)| *t > cutoff);
    }

    /// Takes a reliable message; returns complete messages in order.
    fn on_reliable(&mut self, mseq: u16, more: bool, data: Vec<u8>, out: &mut Vec<Vec<u8>>) {
        if mseq != self.rel_expect && !seq_newer(mseq, self.rel_expect) {
            return; // duplicate
        }
        if mseq.wrapping_sub(self.rel_expect) as usize > WINDOW * 2 {
            return; // far outside the window
        }
        self.rel_buffer.entry(mseq).or_insert((more, data));
        while let Some((more, data)) = self.rel_buffer.remove(&self.rel_expect) {
            self.rel_expect = self.rel_expect.wrapping_add(1);
            if self.partial.len() + data.len() > MAX_MESSAGE {
                self.partial.clear();
                continue;
            }
            self.partial.extend_from_slice(&data);
            if !more {
                out.push(std::mem::take(&mut self.partial));
            }
        }
    }
}

/// Deterministic packet loss for tests (outgoing packets dropped with this chance).
#[derive(Clone, Copy, Debug, Default)]
pub struct Lossy {
    pub drop_percent: u32,
    pub seed: u64,
}

/// See [`Host::parting`].
#[derive(Debug)]
pub struct Parting {
    socket: UdpSocket,
    addr: SocketAddr,
    packet: Vec<u8>,
}

impl Parting {
    /// Sends the disconnect (twice, as [`Host::disconnect`] does). Never blocks.
    pub fn send(&self) {
        let _ = self.socket.send_to(&self.packet, self.addr);
        let _ = self.socket.send_to(&self.packet, self.addr);
    }
}

fn disconnect_packet(session: u64, reason: &str) -> Vec<u8> {
    let mut p = MAGIC.to_vec();
    p.push(K_DISCONNECT);
    p.extend_from_slice(&session.to_le_bytes());
    p.extend_from_slice(&reason.as_bytes()[..reason.len().min(200)]);
    p
}

pub struct Host {
    socket: UdpSocket,
    server: Option<usize>,
    conns: HashMap<SocketAddr, Conn>,
    ids: HashMap<ConnId, SocketAddr>,
    next_id: ConnId,
    events: VecDeque<Event>,
    salt_rng: u64,
    lossy: Lossy,
    buf: Vec<u8>,
    timeout: Duration,
}

fn salt(state: &mut u64) -> u64 {
    // splitmix64 seeded from time and address: unguessable enough for a session tag.
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn seed_now() -> u64 {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    t.as_nanos() as u64 ^ (std::process::id() as u64) << 32
}

impl Host {
    fn bind(addr: SocketAddr, server: Option<usize>) -> io::Result<Self> {
        let socket = UdpSocket::bind(addr)?;
        socket.set_nonblocking(true)?;
        os_buffers(&socket);
        let mut seed = seed_now();
        if let Ok(a) = socket.local_addr() {
            seed ^= u64::from(a.port()) << 48;
        }
        Ok(Self {
            socket,
            server,
            conns: HashMap::new(),
            ids: HashMap::new(),
            next_id: 1,
            events: VecDeque::new(),
            salt_rng: seed,
            lossy: Lossy::default(),
            buf: vec![0u8; 2048],
            timeout: TIMEOUT,
        })
    }

    /// A server host accepting up to `max_conns` connections.
    pub fn server(addr: SocketAddr, max_conns: usize) -> io::Result<Self> {
        Self::bind(addr, Some(max_conns))
    }

    /// A client host (bind `0.0.0.0:0` or `127.0.0.1:0`).
    pub fn client(addr: SocketAddr) -> io::Result<Self> {
        Self::bind(addr, None)
    }

    /// Sets the period of network silence allowed before dropping a peer. `None` restores 10 seconds.
    pub fn set_timeout(&mut self, timeout: Option<Duration>) {
        self.timeout = timeout.unwrap_or(TIMEOUT);
    }

    /// Reliable bytes awaiting an ack, including bytes still waiting to be sent.
    pub fn queued_reliable_bytes(&self, id: ConnId) -> Option<usize> {
        Some(self.conns.get(self.ids.get(&id)?)?.queued_bytes)
    }

    pub fn set_lossy(&mut self, lossy: Lossy) {
        self.lossy = lossy;
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    pub fn addr_of(&self, id: ConnId) -> Option<SocketAddr> {
        self.ids.get(&id).copied()
    }

    /// How long nothing has come from this connection (its heartbeats arrive every 250 ms).
    pub fn quiet_for(&self, id: ConnId, now: Instant) -> Option<Duration> {
        let c = self.conns.get(self.ids.get(&id)?)?;
        Some(now.saturating_duration_since(c.last_recv))
    }

    pub fn stats(&self, id: ConnId) -> Option<Stats> {
        let c = self.conns.get(self.ids.get(&id)?)?;
        let mut s = c.stats;
        s.queued_reliable = c.rel_queue.len();
        Some(s)
    }

    pub fn is_connected(&self, id: ConnId) -> bool {
        self.ids.get(&id).and_then(|a| self.conns.get(a)).is_some_and(|c| c.state == State::Connected)
    }

    pub fn connection_count(&self) -> usize {
        self.conns.values().filter(|c| c.state == State::Connected).count()
    }

    /// Starts connecting to a server; `Connected` or `Disconnected` follows.
    pub fn connect(&mut self, addr: SocketAddr, now: Instant) -> ConnId {
        if let Some(c) = self.conns.get(&addr) {
            return c.id;
        }
        let id = self.next_id;
        self.next_id += 1;
        let s = salt(&mut self.salt_rng);
        self.conns.insert(addr, Conn::new(id, State::Connecting, s, 0, now));
        self.ids.insert(id, addr);
        id
    }

    /// Queues a message. False when the peer is unknown or the message too large.
    pub fn send(&mut self, id: ConnId, channel: Channel, data: &[u8]) -> bool {
        let Some(c) = self.ids.get(&id).and_then(|a| self.conns.get_mut(a)) else { return false };
        match channel {
            Channel::Reliable => {
                if data.len() > MAX_MESSAGE {
                    return false;
                }
                c.queue_reliable(data);
            }
            Channel::Sequenced | Channel::Unreliable => {
                if data.len() > MAX_UNRELIABLE {
                    return false;
                }
                let s = c.seq_next;
                if channel == Channel::Sequenced {
                    c.seq_next = c.seq_next.wrapping_add(1);
                }
                c.unrel_out.push((channel, s, data.to_vec()));
            }
        }
        true
    }

    pub fn send_oob(&mut self, addr: SocketAddr, data: &[u8]) {
        let mut p = OOB.to_vec();
        p.extend_from_slice(data);
        self.raw_send(addr, &p);
    }

    /// Sends a NAT punch packet (ignored by vimp hosts; opens the mapping on the way).
    pub fn send_punch(&mut self, addr: SocketAddr) {
        let mut p = MAGIC.to_vec();
        p.push(K_PUNCH);
        self.raw_send(addr, &p);
    }

    pub fn disconnect(&mut self, id: ConnId, reason: &str) {
        let Some(addr) = self.ids.get(&id).copied() else { return };
        if let Some(c) = self.conns.get(&addr) {
            if c.state == State::Connected {
                let p = disconnect_packet(c.session(), reason);
                // Twice: a lost disconnect only costs the peer a timeout.
                self.raw_send(addr, &p);
                self.raw_send(addr, &p);
            }
        }
        self.drop_conn(addr, reason, false);
    }

    /// A goodbye to `id` that can be said without this host, from a process that is exiting
    /// (a DLL detach, where no frame runs again): a copy of the socket, the peer and the disconnect
    /// packet. `None` unless connected. Taken again after a reconnect (the session changes).
    pub fn parting(&self, id: ConnId, reason: &str) -> Option<Parting> {
        let addr = *self.ids.get(&id)?;
        let c = self.conns.get(&addr).filter(|c| c.state == State::Connected)?;
        Some(Parting { socket: self.socket.try_clone().ok()?, addr, packet: disconnect_packet(c.session(), reason) })
    }

    fn drop_conn(&mut self, addr: SocketAddr, reason: &str, event: bool) {
        if let Some(c) = self.conns.remove(&addr) {
            self.ids.remove(&c.id);
            if event {
                self.events.push_back(Event::Disconnected(c.id, reason.to_string()));
            }
        }
    }

    pub fn poll(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    fn raw_send(&mut self, addr: SocketAddr, data: &[u8]) {
        if self.lossy.drop_percent > 0 && salt(&mut self.lossy.seed) % 100 < u64::from(self.lossy.drop_percent) {
            return;
        }
        // WouldBlock / unreachable: UDP is lossy anyway.
        let _ = self.socket.send_to(data, addr);
    }

    /// Reads every waiting datagram and handles timeouts.
    pub fn update(&mut self, now: Instant) {
        for _ in 0..4096 {
            match self.socket.recv_from(&mut self.buf) {
                Ok((n, from)) => {
                    let data = self.buf[..n].to_vec();
                    self.on_packet(from, &data, now);
                    self.ack_if_due(from, now);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                // Windows reports an ICMP port-unreachable for an earlier send as a recv
                // error (WSAECONNRESET); it says nothing about this socket.
                Err(e) if matches!(e.kind(), io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted | io::ErrorKind::Interrupted) => continue,
                Err(_) => break,
            }
        }
        let mut dead = Vec::new();
        for (addr, c) in &self.conns {
            if now.saturating_duration_since(c.last_recv) > self.timeout {
                dead.push((*addr, if c.state == State::Connecting { "connection timed out" } else { "timed out" }));
            } else if c.queued_bytes > MAX_QUEUED {
                dead.push((*addr, "send queue overflow"));
            }
        }
        for (addr, why) in dead {
            self.drop_conn(addr, why, true);
        }
    }

    /// A bare ack when many packets came in since the last one (see [`ACK_EVERY`]).
    fn ack_if_due(&mut self, addr: SocketAddr, now: Instant) {
        let Some(c) = self.conns.get_mut(&addr) else { return };
        if c.state != State::Connected || c.recv_since_ack < ACK_EVERY {
            return;
        }
        let packet = start_packet(c);
        let seq = c.next_seq;
        c.in_flight.insert(seq, (now, Vec::new()));
        c.next_seq = c.next_seq.wrapping_add(1);
        c.stats.sent_packets += 1;
        c.last_send = now;
        c.need_ack = false;
        c.recv_since_ack = 0;
        self.raw_send(addr, &packet);
    }

    fn on_packet(&mut self, from: SocketAddr, data: &[u8], now: Instant) {
        if data.len() >= 4 && data[..4] == OOB {
            self.events.push_back(Event::Oob(from, data[4..].to_vec()));
            return;
        }
        if data.len() < 5 || data[..4] != MAGIC {
            return;
        }
        let body = &data[5..];
        let u64_at = |b: &[u8], at: usize| -> Option<u64> { b.get(at..at + 8).and_then(|s| s.try_into().ok()).map(u64::from_le_bytes) };
        match data[4] {
            K_CONNECT => {
                let Some(max) = self.server else { return };
                let Some(client_salt) = u64_at(body, 0) else { return };
                if let Some(c) = self.conns.get(&from) {
                    if c.client_salt == client_salt {
                        // A retry: our accept was lost.
                        let reply = accept_packet(c.client_salt, c.server_salt);
                        self.raw_send(from, &reply);
                        return;
                    }
                    // The same address with a new salt: a restarted client.
                    self.drop_conn(from, "reconnected", true);
                }
                if self.connection_count() >= max {
                    let mut p = MAGIC.to_vec();
                    p.push(K_DENY);
                    p.extend_from_slice(&client_salt.to_le_bytes());
                    p.extend_from_slice(b"server full");
                    self.raw_send(from, &p);
                    return;
                }
                let id = self.next_id;
                self.next_id += 1;
                let server_salt = salt(&mut self.salt_rng);
                self.conns.insert(from, Conn::new(id, State::Connected, client_salt, server_salt, now));
                self.ids.insert(id, from);
                self.raw_send(from, &accept_packet(client_salt, server_salt));
                self.events.push_back(Event::Connected(id, from));
            }
            K_ACCEPT => {
                let (Some(cs), Some(ss)) = (u64_at(body, 0), u64_at(body, 8)) else { return };
                let Some(c) = self.conns.get_mut(&from) else { return };
                if c.state != State::Connecting || c.client_salt != cs {
                    return;
                }
                c.server_salt = ss;
                c.state = State::Connected;
                c.last_recv = now;
                let id = c.id;
                self.events.push_back(Event::Connected(id, from));
            }
            K_DENY => {
                let Some(cs) = u64_at(body, 0) else { return };
                if self.conns.get(&from).is_some_and(|c| c.state == State::Connecting && c.client_salt == cs) {
                    let reason = String::from_utf8_lossy(&body[8..]).into_owned();
                    self.drop_conn(from, &format!("refused: {reason}"), true);
                }
            }
            K_DISCONNECT => {
                let Some(session) = u64_at(body, 0) else { return };
                if self.conns.get(&from).is_some_and(|c| c.state == State::Connected && c.session() == session) {
                    let reason = String::from_utf8_lossy(&body[8..]).into_owned();
                    self.drop_conn(from, if reason.is_empty() { "disconnected" } else { &reason }, true);
                }
            }
            K_DATA => self.on_data(from, body, now),
            _ => {}
        }
    }

    fn on_data(&mut self, from: SocketAddr, body: &[u8], now: Instant) {
        let Some(c) = self.conns.get_mut(&from) else { return };
        if c.state != State::Connected || body.len() < 16 {
            return;
        }
        let session = u64::from_le_bytes(body[0..8].try_into().unwrap_or([0; 8]));
        if session != c.session() {
            return;
        }
        let seq = u16::from_le_bytes([body[8], body[9]]);
        let ack = u16::from_le_bytes([body[10], body[11]]);
        let bits = u32::from_le_bytes([body[12], body[13], body[14], body[15]]);
        c.last_recv = now;
        c.stats.recv_packets += 1;
        c.on_ack(ack, bits, now);
        let fresh = c.note_remote(seq);
        if body.len() > 16 {
            c.need_ack = true;
            c.recv_since_ack += 1;
        }
        if !fresh {
            return;
        }
        let id = c.id;
        let mut r = &body[16..];
        let mut done: Vec<Vec<u8>> = Vec::new();
        while let Some((&ch, rest)) = r.split_first() {
            r = rest;
            let Some(ch) = Channel::from_u8(ch & 0x7F) else { return };
            let (mseq, more_flag) = match ch {
                Channel::Reliable => {
                    if r.len() < 3 {
                        return;
                    }
                    let m = u16::from_le_bytes([r[0], r[1]]);
                    let f = r[2] != 0;
                    r = &r[3..];
                    (m, f)
                }
                Channel::Sequenced => {
                    if r.len() < 2 {
                        return;
                    }
                    let m = u16::from_le_bytes([r[0], r[1]]);
                    r = &r[2..];
                    (m, false)
                }
                Channel::Unreliable => (0, false),
            };
            let Some((len, used)) = read_var(r) else { return };
            r = &r[used..];
            if len > r.len() {
                return;
            }
            let payload = r[..len].to_vec();
            r = &r[len..];
            match ch {
                Channel::Reliable => {
                    c.on_reliable(mseq, more_flag, payload, &mut done);
                    for m in done.drain(..) {
                        self.events.push_back(Event::Message(id, Channel::Reliable, m));
                    }
                }
                Channel::Sequenced => {
                    if c.seq_last.is_none_or(|l| seq_newer(mseq, l)) {
                        c.seq_last = Some(mseq);
                        self.events.push_back(Event::Message(id, Channel::Sequenced, payload));
                    }
                }
                Channel::Unreliable => self.events.push_back(Event::Message(id, Channel::Unreliable, payload)),
            }
        }
    }

    /// Sends what is queued: new and timed-out reliable messages, unreliable ones, acks,
    /// heartbeats, and connect retries.
    pub fn flush(&mut self, now: Instant) {
        let addrs: Vec<SocketAddr> = self.conns.keys().copied().collect();
        for addr in addrs {
            let mut packets: Vec<Vec<u8>> = Vec::new();
            {
                let Some(c) = self.conns.get_mut(&addr) else { continue };
                if c.state == State::Connecting {
                    if now.saturating_duration_since(c.last_connect_try) >= CONNECT_RETRY {
                        c.last_connect_try = now;
                        let mut p = MAGIC.to_vec();
                        p.push(K_CONNECT);
                        p.extend_from_slice(&c.client_salt.to_le_bytes());
                        packets.push(p);
                    }
                } else {
                    build_packets(c, now, &mut packets);
                }
            }
            for p in packets {
                self.raw_send(addr, &p);
            }
        }
    }

    /// Time since this connection started.
    pub fn uptime(&self, id: ConnId, now: Instant) -> Option<Duration> {
        let c = self.conns.get(self.ids.get(&id)?)?;
        Some(now.saturating_duration_since(c.started))
    }
}

/// Asks the OS for bigger socket buffers (best effort; only Windows needs it, where the default
/// receive buffer is small enough that a burst is dropped while the game is busy).
#[cfg(windows)]
fn os_buffers(socket: &UdpSocket) {
    use std::os::windows::io::AsRawSocket;
    #[link(name = "ws2_32")]
    unsafe extern "system" {
        fn setsockopt(s: usize, level: i32, name: i32, val: *const u8, len: i32) -> i32;
    }
    const SOL_SOCKET: i32 = 0xFFFF;
    const SO_SNDBUF: i32 = 0x1001;
    const SO_RCVBUF: i32 = 0x1002;
    let size = RCVBUF as i32;
    let raw = socket.as_raw_socket() as usize;
    for opt in [SO_RCVBUF, SO_SNDBUF] {
        // SAFETY: a valid socket handle and a pointer to a live i32 of the length given.
        unsafe {
            setsockopt(raw, SOL_SOCKET, opt, (&raw const size).cast(), 4);
        }
    }
}

#[cfg(not(windows))]
fn os_buffers(_socket: &UdpSocket) {}

fn accept_packet(client_salt: u64, server_salt: u64) -> Vec<u8> {
    let mut p = MAGIC.to_vec();
    p.push(K_ACCEPT);
    p.extend_from_slice(&client_salt.to_le_bytes());
    p.extend_from_slice(&server_salt.to_le_bytes());
    p
}

fn read_var(b: &[u8]) -> Option<(usize, usize)> {
    let mut v = 0usize;
    for (i, &x) in b.iter().enumerate().take(4) {
        v |= usize::from(x & 0x7F) << (7 * i);
        if x & 0x80 == 0 {
            return Some((v, i + 1));
        }
    }
    None
}

fn write_var(out: &mut Vec<u8>, mut v: usize) {
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

fn start_packet(c: &mut Conn) -> Vec<u8> {
    let mut p = Vec::with_capacity(MTU);
    p.extend_from_slice(&MAGIC);
    p.push(K_DATA);
    p.extend_from_slice(&c.session().to_le_bytes());
    p.extend_from_slice(&c.next_seq.to_le_bytes());
    p.extend_from_slice(&c.remote_seq.to_le_bytes());
    p.extend_from_slice(&c.remote_bits.to_le_bytes());
    p
}

const HEADER: usize = 5 + 16;

fn build_packets(c: &mut Conn, now: Instant, out: &mut Vec<Vec<u8>>) {
    let rto = c.rto();
    let mut packet = start_packet(c);
    let mut carried: Vec<u64> = Vec::new();
    let mut resent = 0;
    let finish = |c: &mut Conn, packet: &mut Vec<u8>, carried: &mut Vec<u64>, out: &mut Vec<Vec<u8>>| {
        c.recv_since_ack = 0;
        let seq = c.next_seq;
        c.in_flight.insert(seq, (now, std::mem::take(carried)));
        c.next_seq = c.next_seq.wrapping_add(1);
        c.stats.sent_packets += 1;
        c.last_send = now;
        c.need_ack = false;
        out.push(std::mem::take(packet));
        *packet = start_packet(c);
    };
    // Reliable: what is unsent or overdue, within the sequence span from the oldest unacked and the
    // congestion window (fragments believed in flight count against it).
    let head = c.rel_queue.front().map(|p| p.mseq);
    let mut in_flight = c
        .rel_queue
        .iter()
        .filter(|p| p.sent.is_some_and(|t| now.saturating_duration_since(t) < rto))
        .count();
    let overdue = c.rel_queue.iter().any(|p| p.sent.is_some_and(|t| now.saturating_duration_since(t) >= rto));
    if overdue && now.saturating_duration_since(c.last_loss) >= rto {
        // A loss round: fragments timed out. Halve the window, once per round trip.
        c.last_loss = now;
        c.ssthresh = (c.cwnd / 2.0).max(CWND_MIN);
        c.cwnd = c.ssthresh;
    }
    let limit = c.cwnd as usize;
    for i in 0..c.rel_queue.len() {
        let Some(head) = head else { break };
        if c.rel_queue[i].mseq - head >= WINDOW as u64 {
            break;
        }
        let was_sent = c.rel_queue[i].sent;
        let due = match was_sent {
            None => true,
            Some(t) => now.saturating_duration_since(t) >= rto,
        };
        if !due {
            continue;
        }
        if in_flight >= limit {
            break;
        }
        in_flight += 1;
        let need = 1 + 3 + 3 + c.rel_queue[i].data.len();
        if packet.len() + need > MTU {
            finish(c, &mut packet, &mut carried, out);
        }
        let p = &mut c.rel_queue[i];
        if p.sent.is_some() {
            resent += 1;
        }
        p.sent = Some(now);
        packet.push(Channel::Reliable as u8);
        packet.extend_from_slice(&(p.mseq as u16).to_le_bytes());
        packet.push(u8::from(p.more));
        write_var(&mut packet, p.data.len());
        packet.extend_from_slice(&p.data);
        carried.push(p.mseq);
    }
    c.stats.resent += resent;
    for (ch, s, data) in std::mem::take(&mut c.unrel_out) {
        let need = 1 + 2 + 3 + data.len();
        if packet.len() + need > MTU {
            finish(c, &mut packet, &mut carried, out);
        }
        packet.push(ch as u8);
        if ch == Channel::Sequenced {
            packet.extend_from_slice(&s.to_le_bytes());
        }
        write_var(&mut packet, data.len());
        packet.extend_from_slice(&data);
    }
    if packet.len() > HEADER || c.need_ack || now.saturating_duration_since(c.last_send) >= HEARTBEAT {
        finish(c, &mut packet, &mut carried, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(loss: u32) -> (Host, Host, ConnId, ConnId) {
        let mut s = Host::server("127.0.0.1:0".parse().unwrap(), 8).unwrap();
        let mut c = Host::client("127.0.0.1:0".parse().unwrap()).unwrap();
        s.set_lossy(Lossy { drop_percent: loss, seed: 7 });
        c.set_lossy(Lossy { drop_percent: loss, seed: 11 });
        let now = Instant::now();
        let cid = c.connect(s.local_addr().unwrap(), now);
        let mut sid = None;
        let mut up = false;
        for _ in 0..2000 {
            step(&mut s, &mut c);
            while let Some(e) = s.poll() {
                if let Event::Connected(id, _) = e {
                    sid = Some(id);
                }
            }
            while let Some(e) = c.poll() {
                if matches!(e, Event::Connected(..)) {
                    up = true;
                }
            }
            if up && sid.is_some() {
                break;
            }
        }
        assert!(up, "client connected");
        (s, c, sid.expect("server saw the client"), cid)
    }

    fn step(a: &mut Host, b: &mut Host) {
        let now = Instant::now();
        a.flush(now);
        b.flush(now);
        std::thread::sleep(Duration::from_millis(1));
        let now = Instant::now();
        a.update(now);
        b.update(now);
    }

    #[test]
    fn sequence_compare_wraps() {
        assert!(seq_newer(1, 0));
        assert!(seq_newer(0, 65535));
        assert!(!seq_newer(65535, 0));
        assert!(!seq_newer(5, 5));
    }

    #[test]
    fn reliable_ordered_over_lossy_loopback() {
        let (mut s, mut c, sid, cid) = pair(25);
        // Small, fragmented and empty messages, in order, nothing lost or doubled.
        let msgs: Vec<Vec<u8>> = (0..300u32)
            .map(|i| match i % 3 {
                0 => i.to_le_bytes().to_vec(),
                1 => vec![(i % 251) as u8; 3000 + i as usize],
                _ => Vec::new(),
            })
            .collect();
        for m in &msgs {
            assert!(c.send(cid, Channel::Reliable, m));
        }
        let mut got = Vec::new();
        for _ in 0..20000 {
            step(&mut s, &mut c);
            while let Some(e) = s.poll() {
                if let Event::Message(id, Channel::Reliable, m) = e {
                    assert_eq!(id, sid);
                    got.push(m);
                }
            }
            while c.poll().is_some() {}
            if got.len() == msgs.len() {
                break;
            }
        }
        assert_eq!(got.len(), msgs.len());
        assert!(got == msgs, "in order and intact");
        assert!(c.stats(cid).unwrap().resent > 0, "loss made resends happen");
    }

    #[test]
    fn sequenced_drops_old() {
        let (mut s, mut c, _sid, cid) = pair(0);
        for i in 0..50u8 {
            c.send(cid, Channel::Sequenced, &[i]);
        }
        let mut got = Vec::new();
        for _ in 0..50 {
            step(&mut s, &mut c);
            while let Some(e) = s.poll() {
                if let Event::Message(_, Channel::Sequenced, m) = e {
                    got.push(m[0]);
                }
            }
        }
        assert!(!got.is_empty());
        assert!(got.windows(2).all(|w| w[0] < w[1]), "only ever newer: {got:?}");
        assert!(!c.send(cid, Channel::Unreliable, &vec![0; MTU * 2]), "too large for one packet");
        // Runs as long as fit, none over the limit, all items kept.
        let items: Vec<u32> = (0..100).collect();
        let enc = |r: &[u32]| vec![0u8; 2 + r.len() * 60];
        let msgs = fit_unreliable(&items, enc);
        assert!(msgs.iter().all(|m| m.len() <= MAX_UNRELIABLE));
        assert_eq!(msgs.iter().map(|m| (m.len() - 2) / 60).sum::<usize>(), 100);
        assert_eq!((msgs[0].len() - 2) / 60, (MAX_UNRELIABLE - 2) / 60, "as many as fit");
    }

    #[test]
    fn a_parting_says_goodbye_after_the_host_is_gone() {
        let (mut s, mut c, sid, cid) = pair(0);
        let parting = c.parting(cid, "game closed").expect("connected");
        // The game's process ends: the client host is never run again, only the parting is sent.
        std::mem::forget(c);
        parting.send();
        let mut reason = None;
        for _ in 0..100 {
            s.update(Instant::now());
            while let Some(e) = s.poll() {
                if let Event::Disconnected(id, r) = e {
                    assert_eq!(id, sid);
                    reason = Some(r);
                }
            }
            if reason.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(reason.as_deref(), Some("game closed"));
    }

    #[test]
    fn disconnect_and_timeout() {
        let (mut s, mut c, sid, cid) = pair(0);
        c.disconnect(cid, "bye now");
        let mut reason = None;
        for _ in 0..100 {
            step(&mut s, &mut c);
            while let Some(e) = s.poll() {
                if let Event::Disconnected(id, r) = e {
                    assert_eq!(id, sid);
                    reason = Some(r);
                }
            }
            if reason.is_some() {
                break;
            }
        }
        assert_eq!(reason.as_deref(), Some("bye now"));
        // The server is gone: a client sending into a closed port keeps working (no
        // ConnectionReset error escapes) and times out on its own clock.
        let addr = s.local_addr().unwrap();
        drop(s);
        let mut c2 = Host::client("127.0.0.1:0".parse().unwrap()).unwrap();
        let t0 = Instant::now();
        c2.connect(addr, t0);
        c2.flush(t0);
        c2.update(t0 + Duration::from_millis(5));
        c2.update(t0 + TIMEOUT + Duration::from_secs(1));
        assert!(matches!(c2.poll(), Some(Event::Disconnected(_, r)) if r.contains("timed out")));
    }

    #[test]
    fn oob_and_full_server() {
        let mut s = Host::server("127.0.0.1:0".parse().unwrap(), 1).unwrap();
        let addr = s.local_addr().unwrap();
        let mut a = Host::client("127.0.0.1:0".parse().unwrap()).unwrap();
        let mut b = Host::client("127.0.0.1:0".parse().unwrap()).unwrap();
        let now = Instant::now();
        a.connect(addr, now);
        b.send_oob(addr, b"getinfo x");
        let mut oob = None;
        let mut denied = false;
        let mut b_tried = false;
        for _ in 0..300 {
            let now = Instant::now();
            a.flush(now);
            b.flush(now);
            s.flush(now);
            std::thread::sleep(Duration::from_millis(1));
            let now = Instant::now();
            s.update(now);
            a.update(now);
            b.update(now);
            while let Some(e) = s.poll() {
                if let Event::Oob(from, data) = e {
                    oob = Some(data);
                    s.send_oob(from, b"infoResponse");
                }
            }
            while a.poll().is_some() {}
            if s.connection_count() == 1 && !b_tried {
                b.connect(addr, now);
                b_tried = true;
            }
            while let Some(e) = b.poll() {
                match e {
                    Event::Disconnected(_, r) => {
                        assert!(r.contains("server full"), "{r}");
                        denied = true;
                    }
                    Event::Oob(_, d) => assert_eq!(d, b"infoResponse"),
                    _ => {}
                }
            }
            if denied && oob.is_some() {
                break;
            }
        }
        assert_eq!(oob.as_deref(), Some(&b"getinfo x"[..]));
        assert!(denied);
    }
}

#[cfg(test)]
mod download_tests {
    use super::*;

    #[test]
    fn oldest_unacked_fragment_limits_the_sequence_span() {
        let now = Instant::now();
        let mut conn = Conn::new(1, State::Connected, 1, 2, now);
        conn.cwnd = WINDOW as f32;
        conn.rel_next = (u16::MAX - 63).into();
        let oldest = conn.rel_next;
        for _ in 0..(WINDOW * 3) {
            conn.queue_reliable(&[0]);
        }

        let mut packets = Vec::new();
        let first = conn.next_seq;
        build_packets(&mut conn, now, &mut packets);
        // The first packet is lost. Acks for later packets must not open the window past the gap.
        for seq in first + 1..conn.next_seq {
            conn.on_ack(seq, 0, now + Duration::from_millis(40));
        }
        build_packets(&mut conn, now + Duration::from_millis(41), &mut packets);
        assert!(conn.rel_queue.front().is_some_and(|p| p.mseq == oldest));
        assert!(conn.rel_queue.iter().all(|p| p.sent.is_none() || (p.mseq.wrapping_sub(oldest) as usize) < WINDOW));

        conn.on_ack(first, 0, now + Duration::from_millis(80));
        build_packets(&mut conn, now + Duration::from_millis(81), &mut packets);
        assert!(conn.rel_queue.iter().any(|p| p.sent.is_some() && p.mseq.wrapping_sub(oldest) as usize >= WINDOW));
    }
}
