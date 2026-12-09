//! Asking servers how they are: the `getinfo` status query (see `vimp_proto::status`) to one
//! address, or broadcast on the LAN, and room codes looked up through a rendezvous service. The
//! query is padded to `QUERY_PAD_FULL`, so newer servers add the browser's details (description,
//! tags, players, mods...) to their answer.
//!
//! One UDP socket; a thread reads it and stamps each answer with its arrival time, and
//! [`Prober::poll`] (called from the UI loop) takes them. Every query has its own random
//! challenge, so an answer is matched to what was asked and its ping is the time from the
//! question to the answer, however often the UI polls.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use vimp_proto::status::{self, ServerInfo};

const OOB: [u8; 4] = [0xFF; 4];
/// The ports a LAN search asks on: the default and the next few (a second host on one PC).
pub const LAN_PORTS: [u16; 4] = [30120, 30121, 30122, 30123];
/// A question with no answer after this is dropped (the server is shown as not answering).
pub const TIMEOUT: Duration = Duration::from_secs(3);

/// A server's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// Where the answer came from (for a server on this PC: 127.0.0.1).
    pub from: SocketAddr,
    /// The address that was asked (None: a LAN broadcast).
    pub asked: Option<SocketAddr>,
    pub info: ServerInfo,
    pub ping_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Info(Answer),
    /// A room code's host, from the rendezvous service (it is queried next).
    Room { code: String, host: SocketAddr },
    RoomUnknown { code: String },
    /// Rooms on the rendezvous service's public list (their hosts are asked next).
    Public { rooms: Vec<(String, SocketAddr)> },
}

/// Most pages of the public list read (20 rooms a page).
pub const MAX_LIST_PAGES: u32 = 10;

struct Asked {
    at: Instant,
    to: Option<SocketAddr>,
}

pub struct Prober {
    sock: UdpSocket,
    asked: HashMap<String, Asked>,
    rooms: HashMap<String, (SocketAddr, Instant)>,
    /// The public list being read: (service, next page, asked at).
    listing: Option<(SocketAddr, u32, Instant)>,
    rng: u64,
    /// Datagrams as they arrived (time, sender, bytes), from the reader thread.
    incoming: mpsc::Receiver<(Instant, SocketAddr, Vec<u8>)>,
    local_ips: Vec<IpAddr>,
}

/// Reads `sock` until the [`Prober`] is gone.
fn reader(sock: UdpSocket, tx: mpsc::Sender<(Instant, SocketAddr, Vec<u8>)>) {
    let mut buf = vec![0u8; 2048];
    loop {
        match sock.recv_from(&mut buf) {
            Ok((n, from)) => {
                if n >= 4 && buf[..4] == OOB && tx.send((Instant::now(), from, buf[4..n].to_vec())).is_err() {
                    return;
                }
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                // The timeout lets the thread notice the prober went away.
                if tx.send((Instant::now(), SocketAddr::from(([0, 0, 0, 0], 0)), Vec::new())).is_err() {
                    return;
                }
            }
            // Windows reports an ICMP port-unreachable for an earlier send as a recv error.
            Err(e) if matches!(e.kind(), io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted | io::ErrorKind::Interrupted) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// This PC's LAN address (the one a default route uses; no packet is sent).
pub fn lan_ip() -> Option<Ipv4Addr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    match s.local_addr().ok()? {
        SocketAddr::V4(a) if !a.ip().is_unspecified() => Some(*a.ip()),
        _ => None,
    }
}

/// Where a LAN search is sent: the limited broadcast (Windows sends it out of one adapter
/// only), the directed broadcast of this PC's /24, and this PC itself.
pub fn lan_targets(lan: Option<Ipv4Addr>, ports: &[u16]) -> Vec<SocketAddr> {
    let mut ips = vec![Ipv4Addr::BROADCAST];
    if let Some(ip) = lan {
        let o = ip.octets();
        ips.push(Ipv4Addr::new(o[0], o[1], o[2], 255));
    }
    ips.push(Ipv4Addr::LOCALHOST);
    ips.iter().flat_map(|ip| ports.iter().map(move |p| SocketAddr::V4(SocketAddrV4::new(*ip, *p)))).collect()
}

impl Prober {
    pub fn new() -> io::Result<Self> {
        Self::bind("0.0.0.0:0".parse().expect("constant"))
    }

    pub fn bind(addr: SocketAddr) -> io::Result<Self> {
        let sock = UdpSocket::bind(addr)?;
        // Broadcast may be refused (some sandboxes); unicast still works.
        let _ = sock.set_broadcast(true);
        let read = sock.try_clone()?;
        read.set_read_timeout(Some(Duration::from_millis(500)))?;
        let (tx, incoming) = mpsc::channel();
        std::thread::Builder::new().name("vimp-launcher-query".into()).spawn(move || reader(read, tx))?;
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64) ^ (u64::from(std::process::id()) << 32);
        let mut local_ips = vec![IpAddr::V4(Ipv4Addr::LOCALHOST)];
        if let Some(ip) = lan_ip() {
            local_ips.push(IpAddr::V4(ip));
        }
        Ok(Self { sock, asked: HashMap::new(), rooms: HashMap::new(), listing: None, rng: seed, incoming, local_ips })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.sock.local_addr()
    }

    fn send(&self, to: SocketAddr, text: &str) {
        let mut p = OOB.to_vec();
        p.extend_from_slice(text.as_bytes());
        // Unreachable or refused: it shows as no answer.
        let _ = self.sock.send_to(&p, to);
    }

    fn challenge(&mut self) -> String {
        format!("{:012x}", splitmix(&mut self.rng) & 0xFFFF_FFFF_FFFF)
    }

    /// Asks one server.
    pub fn probe(&mut self, to: SocketAddr, now: Instant) {
        let c = self.challenge();
        self.send(to, &status::query_full(&c));
        self.asked.insert(c, Asked { at: now, to: Some(to) });
    }

    /// Asks every server on the LAN (answers come in as [`Reply::Info`] with `asked: None`).
    pub fn search_lan(&mut self, ports: &[u16], now: Instant) {
        let c = self.challenge();
        let q = status::query_full(&c);
        for to in lan_targets(lan_ip(), ports) {
            self.send(to, &q);
        }
        self.asked.insert(c, Asked { at: now, to: None });
    }

    /// Asks the rendezvous service where a room code's host is.
    pub fn lookup_room(&mut self, rendezvous: SocketAddr, code: &str, now: Instant) {
        self.send(rendezvous, &format!("rv lookup {code}"));
        self.rooms.insert(code.to_string(), (rendezvous, now));
    }

    /// Reads the rendezvous service's public server list (page by page).
    pub fn list_public(&mut self, rendezvous: SocketAddr, now: Instant) {
        self.send(rendezvous, &vimp_net::punch::list_query(0));
        self.listing = Some((rendezvous, 0, now));
    }

    /// Questions still waiting for an answer.
    pub fn waiting(&self) -> usize {
        self.asked.len() + self.rooms.len() + usize::from(self.listing.is_some())
    }

    /// Reads every answer that came in.
    pub fn poll(&mut self, now: Instant) -> Vec<Reply> {
        let mut out = Vec::new();
        while let Ok((at, from, data)) = self.incoming.try_recv() {
            if data.is_empty() {
                continue;
            }
            let text = String::from_utf8_lossy(&data).into_owned();
            if let Some(r) = self.on_text(from, &text, at) {
                out.push(r);
            }
        }
        self.asked.retain(|_, a| now.saturating_duration_since(a.at) < TIMEOUT);
        self.rooms.retain(|_, (_, t)| now.saturating_duration_since(*t) < TIMEOUT);
        if self.listing.is_some_and(|(_, _, t)| now.saturating_duration_since(t) >= TIMEOUT) {
            self.listing = None;
        }
        out
    }

    /// One answer that arrived at `at`.
    fn on_text(&mut self, from: SocketAddr, text: &str, at: Instant) -> Option<Reply> {
        if let Some(info) = ServerInfo::decode(text) {
            let asked = self.asked.get(&info.challenge)?;
            let ping_ms = u32::try_from(at.saturating_duration_since(asked.at).as_millis()).unwrap_or(u32::MAX);
            let to = asked.to;
            if to.is_some() {
                self.asked.remove(&info.challenge);
            }
            // A server on this PC answers a broadcast from its LAN address too: one entry.
            let from = if to.is_none() && self.local_ips.contains(&from.ip()) { SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), from.port()) } else { from };
            return Some(Reply::Info(Answer { from, asked: to, info, ping_ms }));
        }
        let reply = vimp_net::punch::parse_reply(text)?;
        if let vimp_net::punch::RvReply::Servers { page, more, rooms } = reply {
            let (rv, want, _) = self.listing?;
            if rv != from || page != want {
                return None;
            }
            self.listing = None;
            if more && page + 1 < MAX_LIST_PAGES {
                self.send(rv, &vimp_net::punch::list_query(page + 1));
                self.listing = Some((rv, page + 1, at));
            }
            for (_, host) in &rooms {
                self.probe(*host, at);
            }
            return Some(Reply::Public { rooms });
        }
        let (code, found) = match reply {
            vimp_net::punch::RvReply::Found { code, host } => (code, Some(host)),
            vimp_net::punch::RvReply::Unknown { code } => (code, None),
            _ => return None,
        };
        let (rv, _) = self.rooms.remove(&code)?;
        if rv != from {
            return None;
        }
        Some(match found {
            Some(host) => {
                // The service tells the host about us and it punches toward us; our query opens
                // our side.
                self.probe(host, at);
                Reply::Room { code, host }
            }
            None => Reply::RoomUnknown { code },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lan_targets_cover_broadcast_subnet_and_this_pc() {
        let t = lan_targets(Some(Ipv4Addr::new(192, 168, 7, 23)), &[30120, 30121]);
        for want in ["255.255.255.255:30120", "192.168.7.255:30121", "127.0.0.1:30120"] {
            assert!(t.contains(&want.parse().unwrap()), "{want} in {t:?}");
        }
        assert_eq!(t.len(), 6);
        assert_eq!(lan_targets(None, &[1]).len(), 2);
    }

    #[test]
    fn answers_match_their_question() {
        let mut p = Prober::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let fake = UdpSocket::bind("127.0.0.1:0").unwrap();
        let to = fake.local_addr().unwrap();
        let t0 = Instant::now();
        p.probe(to, t0);
        let mut buf = [0u8; 2048];
        fake.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let (n, back) = fake.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..4], &OOB);
        assert_eq!(n, 4 + status::QUERY_PAD_FULL, "the query is padded (room for the browser's details)");
        let challenge = status::parse_query(&String::from_utf8_lossy(&buf[4..n])).unwrap();
        let answer = |c: &str| {
            let info = ServerInfo { hostname: "fake".into(), clients: 2, max_clients: 8, protocol: Some(6), challenge: c.into(), password: Some(false), version: "t".into(), ..Default::default() };
            let mut pkt = OOB.to_vec();
            pkt.extend_from_slice(info.encode().as_bytes());
            fake.send_to(&pkt, back).unwrap();
        };
        answer("not-asked");
        answer(&challenge);
        answer(&challenge); // a duplicate is not a second answer
        std::thread::sleep(Duration::from_millis(100));
        // Polled late: the ping is still the arrival time, not the poll time.
        let r = p.poll(t0 + Duration::from_secs(2));
        assert_eq!(r.len(), 1, "{r:?}");
        let Reply::Info(a) = &r[0] else { panic!("{r:?}") };
        assert_eq!((a.from, a.asked, a.info.clients), (to, Some(to), 2));
        assert!(a.ping_ms < 100, "{}", a.ping_ms);
        assert_eq!(p.waiting(), 0);
        // Nobody answers: the question expires.
        p.probe("127.0.0.1:9".parse().unwrap(), t0);
        assert_eq!(p.waiting(), 1);
        assert!(p.poll(t0 + TIMEOUT).is_empty());
        assert_eq!(p.waiting(), 0);
    }

    #[test]
    fn rooms_resolve_through_the_service() {
        let mut p = Prober::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let rv_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        rv_sock.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut rv = vimp_net::punch::Rendezvous::new(3);
        let host: SocketAddr = "127.0.0.1:30177".parse().unwrap();
        let code = match vimp_net::punch::parse_reply(&rv.handle(host, "rv register k", Instant::now())[0].1) {
            Some(vimp_net::punch::RvReply::Registered { code, .. }) => code,
            r => panic!("{r:?}"),
        };
        let t0 = Instant::now();
        p.lookup_room(rv_sock.local_addr().unwrap(), &code, t0);
        p.lookup_room(rv_sock.local_addr().unwrap(), "ZZZZZZ", t0);
        let mut buf = [0u8; 512];
        for _ in 0..2 {
            let (n, from) = rv_sock.recv_from(&mut buf).unwrap();
            let text = String::from_utf8_lossy(&buf[4..n]).into_owned();
            for (to, reply) in rv.handle(from, &text, Instant::now()) {
                if to == from {
                    let mut pkt = OOB.to_vec();
                    pkt.extend_from_slice(reply.as_bytes());
                    rv_sock.send_to(&pkt, to).unwrap();
                }
            }
        }
        std::thread::sleep(Duration::from_millis(100));
        let mut r = p.poll(t0);
        r.sort_by_key(|x| format!("{x:?}"));
        assert!(r.contains(&Reply::Room { code: code.clone(), host }), "{r:?}");
        assert!(r.contains(&Reply::RoomUnknown { code: "ZZZZZZ".into() }), "{r:?}");
        assert_eq!(p.waiting(), 1, "the host found is asked for its status next");
    }
}
