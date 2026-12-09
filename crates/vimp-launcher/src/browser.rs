//! The server list: LAN servers found by broadcast, favourites, recent servers and whatever was
//! typed in Direct connect, each asked for its status, with a protocol verdict.

use std::net::{SocketAddr, ToSocketAddrs};
use std::time::Instant;

use vimp_proto::joincode::{JoinTarget, parse_join};
use vimp_proto::status::ServerInfo;

use crate::query::{LAN_PORTS, Prober, Reply, TIMEOUT};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Not asked (a room code with no rendezvous service set).
    NotAsked,
    Asking,
    NoAnswer(String),
    Up { info: ServerInfo, ping_ms: u32 },
}

/// May this server be joined with this pack?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    /// Its protocol is not the pack's: refused.
    Mismatch { server: u16, ours: u16 },
    /// No answer yet: allowed (it may still be starting, or not answer queries).
    Unknown,
}

pub fn verdict(status: &Status, ours: u16) -> Verdict {
    match status {
        Status::Up { info, .. } => match info.protocol {
            Some(p) if p != ours => Verdict::Mismatch { server: p, ours },
            Some(_) => Verdict::Ok,
            None => Verdict::Unknown,
        },
        _ => Verdict::Unknown,
    }
}

/// What pressing Connect on a server does now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoinDecision {
    /// Its status is being asked: decide when the answer (or the timeout) is in.
    Wait,
    Refuse(String),
    /// Start the game; with a note when the server's status is not known.
    Go(Option<String>),
}

/// The join rule: a protocol mismatch is refused, a password server needs a password, a server
/// still being asked is waited for, and one that did not answer may be tried.
pub fn join_decision(status: &Status, ours: u16, have_password: bool) -> JoinDecision {
    match (status, verdict(status, ours)) {
        (Status::Asking, _) => JoinDecision::Wait,
        (_, Verdict::Mismatch { server, ours }) => {
            JoinDecision::Refuse(format!("refused: this server runs protocol {server}, your pack's vimp.asi speaks {ours}. Both need the same pack."))
        }
        (Status::Up { info, .. }, _) if info.password == Some(true) && !have_password => {
            JoinDecision::Refuse("this server needs a password: type it beside Connect".into())
        }
        (Status::Up { .. }, Verdict::Ok) => JoinDecision::Go(None),
        (Status::NotAsked, _) => JoinDecision::Go(Some("its status could not be asked".into())),
        _ => JoinDecision::Go(Some("the server did not answer the status query; trying to join anyway".into())),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// What is joined (`ip:port` or a room code); also the entry's key.
    pub target: String,
    pub addr: Option<SocketAddr>,
    pub room: Option<String>,
    pub lan: bool,
    /// On the internet list: the master list, or the rendezvous service's public list (joined by
    /// its room code).
    pub public: bool,
    /// The master list's join id, and what the master says about it (shown until the server
    /// itself answers).
    pub join_id: Option<String>,
    pub listed: Option<ServerInfo>,
    pub status: Status,
    asked: Option<Instant>,
}

impl Entry {
    pub fn new(target: &str, default_port: u16) -> Option<Self> {
        let (target, addr, room) = match parse_join(target, default_port)? {
            JoinTarget::Addr(a) => (a.to_string(), Some(a), None),
            JoinTarget::Room(c) => (c.clone(), None, Some(c)),
        };
        Some(Self { target, addr, room, lan: false, public: false, join_id: None, listed: None, status: Status::NotAsked, asked: None })
    }

    pub fn info(&self) -> Option<&ServerInfo> {
        match &self.status {
            Status::Up { info, .. } => Some(info),
            _ => None,
        }
    }
}

/// The canonical form of a saved or typed target (`ip:port` or a room code).
pub fn key_of(target: &str, default_port: u16) -> Option<String> {
    Entry::new(target, default_port).map(|e| e.target)
}

pub struct Browser {
    pub entries: Vec<Entry>,
    /// The master list as last read (re-added at every refresh, until read again).
    master: Vec<vimp_proto::master::Listed>,
    prober: Option<Prober>,
    pub error: Option<String>,
    pub default_port: u16,
}

impl Browser {
    /// The query socket binds `0.0.0.0:0`, or `VIMP_LAUNCHER_BIND` (one adapter's address, or
    /// `127.0.0.1:0` to stay on this PC).
    pub fn new(default_port: u16) -> Self {
        let bind = std::env::var("VIMP_LAUNCHER_BIND").ok().and_then(|b| b.trim().parse().ok());
        let (prober, error) = match bind.map_or_else(Prober::new, Prober::bind) {
            Ok(p) => (Some(p), None),
            Err(e) => (None, Some(format!("cannot open a UDP socket for the server list: {e}"))),
        };
        Self { entries: Vec::new(), master: Vec::new(), prober, error, default_port }
    }

    /// A browser that asks nobody (the demo).
    pub fn offline(default_port: u16) -> Self {
        Self { entries: Vec::new(), master: Vec::new(), prober: None, error: None, default_port }
    }

    #[cfg(test)]
    fn with_prober(p: Prober, default_port: u16) -> Self {
        Self { entries: Vec::new(), master: Vec::new(), prober: Some(p), error: None, default_port }
    }

    pub fn get(&self, target: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.target == target)
    }

    /// Makes sure `target` has an entry; returns its key.
    pub fn ensure(&mut self, target: &str) -> Option<String> {
        let e = Entry::new(target, self.default_port)?;
        let key = e.target.clone();
        if self.get(&key).is_none() {
            self.entries.push(e);
        }
        Some(key)
    }

    /// Asks one entry again.
    pub fn ask(&mut self, target: &str, rendezvous: Option<SocketAddr>, now: Instant) {
        let Some(p) = self.prober.as_mut() else { return };
        let Some(e) = self.entries.iter_mut().find(|e| e.target == target) else { return };
        if let Some(a) = e.addr {
            p.probe(a, now);
        } else if let (Some(room), Some(rv)) = (&e.room, rendezvous) {
            p.lookup_room(rv, room, now);
        } else {
            e.status = Status::NotAsked;
            return;
        }
        e.status = Status::Asking;
        e.asked = Some(now);
    }

    /// Asks every saved or typed server (`keep`: favourites, recent, the direct connect box),
    /// and the LAN (and the public list if `public`). Servers only found on the LAN or the public
    /// list go away until they are found again; saved ones stay, as "no answer" if they are gone.
    pub fn refresh(&mut self, rendezvous: Option<SocketAddr>, public: bool, keep: &[String], now: Instant) {
        self.entries.retain(|e| keep.contains(&e.target));
        for e in &mut self.entries {
            e.lan = false;
            e.public = false;
            e.join_id = None;
            e.listed = None;
            if e.room.is_some() {
                e.addr = None; // looked up again: the host may have moved
            }
        }
        for k in keep {
            self.ensure(k);
        }
        self.add_master();
        if let (true, Some(rv), Some(p)) = (public, rendezvous, self.prober.as_mut()) {
            p.list_public(rv, now);
        }
        let targets: Vec<String> = self.entries.iter().map(|e| e.target.clone()).collect();
        for t in targets {
            self.ask(&t, rendezvous, now);
        }
        let mut ports = LAN_PORTS.to_vec();
        if !ports.contains(&self.default_port) {
            ports.push(self.default_port);
        }
        if let Some(p) = self.prober.as_mut() {
            p.search_lan(&ports, now);
        }
    }

    /// The master list just read: its servers are listed (on the Internet tab) and asked for their
    /// status. An empty list takes them away at the next refresh.
    pub fn set_master(&mut self, list: Vec<vimp_proto::master::Listed>, rendezvous: Option<SocketAddr>, now: Instant) {
        self.master = list;
        let fresh = self.add_master();
        for t in fresh {
            self.ask(&t, rendezvous, now);
        }
    }

    /// Entries for the master list's servers (by address); returns the ones that are not being
    /// asked yet.
    fn add_master(&mut self) -> Vec<String> {
        let mut fresh = Vec::new();
        for l in &self.master {
            let key = std::net::SocketAddr::V4(l.addr).to_string();
            let e = match self.entries.iter_mut().find(|e| e.target == key) {
                Some(e) => e,
                None => {
                    let Some(e) = Entry::new(&key, self.default_port) else { continue };
                    self.entries.push(e);
                    self.entries.last_mut().expect("just pushed")
                }
            };
            e.public = true;
            e.join_id = Some(l.id.clone());
            e.listed = Some(l.info.clone());
            if e.status != Status::Asking {
                fresh.push(key);
            }
        }
        fresh
    }

    /// The entry with this master join id.
    pub fn by_join_id(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.join_id.as_deref() == Some(id))
    }

    /// Takes answers in; returns (target, server name) for each answer (to rename saved ones).
    pub fn poll(&mut self, now: Instant) -> Vec<(String, String)> {
        let Some(p) = self.prober.as_mut() else { return Vec::new() };
        let replies = p.poll(now);
        let mut named = Vec::new();
        for r in replies {
            match r {
                Reply::Info(a) => {
                    let status = Status::Up { info: a.info.clone(), ping_ms: a.ping_ms };
                    match a.asked {
                        Some(asked) => {
                            for e in self.entries.iter_mut().filter(|e| e.addr == Some(asked)) {
                                e.status = status.clone();
                                named.push((e.target.clone(), a.info.hostname.clone()));
                            }
                        }
                        None => {
                            let key = a.from.to_string();
                            match self.entries.iter_mut().find(|e| e.target == key) {
                                Some(e) => {
                                    e.lan = true;
                                    e.status = status;
                                }
                                None => self.entries.push(Entry { target: key, addr: Some(a.from), room: None, lan: true, public: false, join_id: None, listed: None, status, asked: Some(now) }),
                            }
                        }
                    }
                }
                Reply::Room { code, host } => {
                    for e in self.entries.iter_mut().filter(|e| e.room.as_deref() == Some(code.as_str())) {
                        e.addr = Some(host);
                        e.asked = Some(now);
                    }
                }
                Reply::Public { rooms } => {
                    for (code, host) in rooms {
                        match self.entries.iter_mut().find(|e| e.target == code) {
                            Some(e) => {
                                e.public = true;
                                e.addr = Some(host);
                                e.status = Status::Asking;
                                e.asked = Some(now);
                            }
                            None => self.entries.push(Entry {
                                target: code.clone(),
                                addr: Some(host),
                                room: Some(code),
                                lan: false,
                                public: true,
                                join_id: None,
                                listed: None,
                                status: Status::Asking,
                                asked: Some(now),
                            }),
                        }
                    }
                }
                Reply::RoomUnknown { code } => {
                    for e in self.entries.iter_mut().filter(|e| e.room.as_deref() == Some(code.as_str())) {
                        e.status = Status::NoAnswer("room not found (the host is not hosting)".into());
                    }
                }
            }
        }
        for e in &mut self.entries {
            if e.status == Status::Asking && e.asked.is_some_and(|t| now.saturating_duration_since(t) >= TIMEOUT) {
                e.status = Status::NoAnswer("no answer".into());
            }
        }
        named
    }

    pub fn waiting(&self) -> bool {
        self.prober.as_ref().is_some_and(|p| p.waiting() > 0)
    }
}

/// A rendezvous service's address (`host:port`; a DNS name is looked up).
pub fn resolve(rendezvous: &str) -> Option<SocketAddr> {
    let r = rendezvous.trim();
    if r.is_empty() {
        return None;
    }
    r.to_socket_addrs().ok()?.find(SocketAddr::is_ipv4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdicts() {
        let up = |p: Option<u16>| Status::Up { info: ServerInfo { protocol: p, ..Default::default() }, ping_ms: 1 };
        assert_eq!(verdict(&up(Some(6)), 6), Verdict::Ok);
        assert_eq!(verdict(&up(Some(5)), 6), Verdict::Mismatch { server: 5, ours: 6 });
        assert_eq!(verdict(&up(None), 6), Verdict::Unknown);
        assert_eq!(verdict(&Status::NoAnswer("x".into()), 6), Verdict::Unknown);
    }

    #[test]
    fn join_rule() {
        let up = |p: u16, pw: Option<bool>| Status::Up { info: ServerInfo { protocol: Some(p), password: pw, ..Default::default() }, ping_ms: 1 };
        assert_eq!(join_decision(&up(6, Some(false)), 6, false), JoinDecision::Go(None));
        assert!(matches!(join_decision(&up(5, Some(false)), 6, true), JoinDecision::Refuse(m) if m.contains("protocol 5")));
        assert!(matches!(join_decision(&up(6, Some(true)), 6, false), JoinDecision::Refuse(m) if m.contains("password")));
        assert_eq!(join_decision(&up(6, Some(true)), 6, true), JoinDecision::Go(None));
        assert_eq!(join_decision(&up(6, None), 6, false), JoinDecision::Go(None), "an old server's lock is unknown");
        // Being asked again (every refresh): wait, never slip through as unknown.
        assert_eq!(join_decision(&Status::Asking, 6, true), JoinDecision::Wait);
        assert!(matches!(join_decision(&Status::NoAnswer("x".into()), 6, false), JoinDecision::Go(Some(_))));
        assert!(matches!(join_decision(&Status::NotAsked, 6, false), JoinDecision::Go(Some(_))));
    }

    /// A favourite also seen on the LAN stays a favourite when it goes away.
    #[test]
    fn saved_servers_survive_refreshes() {
        use std::time::Duration;
        let mut server = vimp_server::Server::new(
            vimp_server::ServerConfig { endpoint: "127.0.0.1:0".parse().unwrap(), hostname: "fav".into(), ..Default::default() },
            Box::new(vimp_server::NoScripts),
        )
        .unwrap();
        let addr = server.local_addr();
        // The LAN search asks 127.0.0.1 on the default port: this server is found there too.
        let mut b = Browser::with_prober(Prober::bind("127.0.0.1:0".parse().unwrap()).unwrap(), addr.port());
        let key = addr.to_string();
        let keep = vec![key.clone()];
        let wait_up = |b: &mut Browser, server: &mut vimp_server::Server| {
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(3) && !b.get(&key).is_some_and(|e| e.lan && matches!(e.status, Status::Up { .. })) {
                server.tick(Instant::now());
                std::thread::sleep(Duration::from_millis(5));
                b.poll(Instant::now());
            }
        };
        b.refresh(None, false, &keep, Instant::now());
        wait_up(&mut b, &mut server);
        assert!(b.get(&key).is_some_and(|e| e.lan), "found by the LAN search as well");
        b.refresh(None, false, &keep, Instant::now());
        wait_up(&mut b, &mut server);
        // (Another server on this PC, on a LAN port, may answer the search too: not counted.)
        assert_eq!(b.entries.iter().filter(|e| e.addr.is_some_and(|a| a.port() == addr.port())).count(), 1, "one entry, not two");
        drop(server);
        let t = Instant::now();
        b.refresh(None, false, &keep, t);
        b.poll(t + TIMEOUT);
        let e = b.get(&key).expect("still listed after the server went away");
        assert_eq!(e.status, Status::NoAnswer("no answer".into()));
        assert!(!e.lan);
    }

    /// Master list servers are listed by address, asked, and keep the master's details until they
    /// answer; a saved one that is also listed is one entry.
    #[test]
    fn master_list_servers_are_asked() {
        use std::time::Duration;
        let mut server = vimp_server::Server::new(
            vimp_server::ServerConfig { endpoint: "127.0.0.1:0".parse().unwrap(), hostname: "from status".into(), ..Default::default() },
            Box::new(vimp_server::NoScripts),
        )
        .unwrap();
        let addr = match server.local_addr() {
            SocketAddr::V4(a) => a,
            a => panic!("{a}"),
        };
        let listed = |id: &str, a: std::net::SocketAddrV4, name: &str| vimp_proto::master::Listed {
            id: id.into(),
            addr: a,
            info: ServerInfo { hostname: name.into(), clients: 3, max_clients: 8, ..Default::default() },
            locale: String::new(),
        };
        let silent: std::net::SocketAddrV4 = "203.0.113.1:9".parse().unwrap();
        let mut b = Browser::with_prober(Prober::bind("127.0.0.1:0".parse().unwrap()).unwrap(), 30120);
        let key = addr.to_string();
        let t0 = Instant::now();
        b.refresh(None, false, std::slice::from_ref(&key), t0);
        b.set_master(vec![listed("5ar4hhx", addr, "from master"), listed("6bs5jjy", silent, "silent")], None, t0);
        assert_eq!(b.entries.iter().filter(|e| e.target == key).count(), 1, "saved and listed: one entry");
        let e = b.by_join_id("6bs5jjy").unwrap();
        assert!(e.public && e.status == Status::Asking);
        assert_eq!(e.listed.as_ref().map(|i| i.hostname.as_str()), Some("silent"));
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(3) && !matches!(b.get(&key).unwrap().status, Status::Up { .. }) {
            server.tick(Instant::now());
            std::thread::sleep(Duration::from_millis(5));
            b.poll(Instant::now());
        }
        let e = b.by_join_id("5ar4hhx").unwrap();
        assert_eq!(e.info().map(|i| i.hostname.as_str()), Some("from status"), "the server's own answer counts");
        b.poll(t0 + TIMEOUT);
        assert_eq!(b.by_join_id("6bs5jjy").unwrap().status, Status::NoAnswer("no answer".into()), "listed but not answering");
        // A refresh keeps the master's servers until the list is read again (empty: gone).
        b.refresh(None, false, &[], Instant::now());
        assert!(b.by_join_id("6bs5jjy").is_some());
        b.set_master(Vec::new(), None, Instant::now());
        b.refresh(None, false, &[], Instant::now());
        assert!(b.by_join_id("6bs5jjy").is_none() && b.get("203.0.113.1:9").is_none());
    }

    #[test]
    fn keys() {
        assert_eq!(key_of("10.0.0.1", 30120).as_deref(), Some("10.0.0.1:30120"));
        assert_eq!(key_of("abc12o", 30120).as_deref(), Some("ABC120"));
        assert_eq!(key_of("bad name", 30120), None);
    }

    #[test]
    fn public_list_through_a_real_rendezvous_service() {
        use std::time::Duration;
        let mut rv_host = vimp_net::Host::server("127.0.0.1:0".parse().unwrap(), 0).unwrap();
        let rv_addr = rv_host.local_addr().unwrap();
        let mut rv = vimp_net::punch::Rendezvous::new(5);
        let server = |name: &str, public: bool| {
            let cfg = vimp_server::ServerConfig {
                endpoint: "127.0.0.1:0".parse().unwrap(),
                hostname: name.into(),
                description: "Races every hour".into(),
                tags: vec!["racing".into(), "eu".into()],
                gametype: "Racing".into(),
                ..Default::default()
            };
            let mut s = vimp_server::Server::new(cfg, Box::new(vimp_server::NoScripts)).unwrap();
            s.rendezvous = Some(rv_addr);
            s.public = public;
            s
        };
        let mut listed = server("listed", true);
        let mut private = server("private", false);
        let mut pump = |listed: &mut vimp_server::Server, private: &mut vimp_server::Server| {
            let now = Instant::now();
            listed.tick(now);
            private.tick(now);
            rv_host.update(now);
            while let Some(e) = rv_host.poll() {
                if let vimp_net::Event::Oob(from, d) = e {
                    for (to, reply) in rv.handle(from, &String::from_utf8_lossy(&d), now) {
                        rv_host.send_oob(to, reply.as_bytes());
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let t = Instant::now();
        while (listed.room_code.is_none() || private.room_code.is_none()) && t.elapsed() < Duration::from_secs(5) {
            pump(&mut listed, &mut private);
        }
        let code = listed.room_code.clone().expect("registered");
        let mut b = Browser::with_prober(Prober::bind("127.0.0.1:0".parse().unwrap()).unwrap(), 30120);
        b.refresh(Some(rv_addr), true, &[], Instant::now());
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(5) && !b.get(&code).is_some_and(|e| matches!(e.status, Status::Up { .. })) {
            pump(&mut listed, &mut private);
            b.poll(Instant::now());
        }
        let e = b.get(&code).expect("the public server is listed by its room code");
        assert!(e.public && e.room.as_deref() == Some(code.as_str()));
        assert_eq!(e.info().map(|i| i.hostname.as_str()), Some("listed"));
        // The browser's details come with the status answer.
        let i = e.info().unwrap();
        assert_eq!((i.description.as_str(), i.tags.clone(), i.gametype.as_str()), ("Races every hour", vec!["racing".to_string(), "eu".to_string()], "Racing"));
        assert_eq!(b.entries.iter().filter(|e| e.public).count(), 1, "the private server is not listed");
        // Off: the list is not read, and listed entries go at the next refresh.
        b.refresh(Some(rv_addr), false, &[], Instant::now());
        assert!(b.get(&code).is_none());
    }

    #[test]
    fn a_real_server_answers_into_its_entry() {
        let mut server = vimp_server::Server::new(
            vimp_server::ServerConfig { endpoint: "127.0.0.1:0".parse().unwrap(), hostname: "unit".into(), password: "x".into(), ..Default::default() },
            Box::new(vimp_server::NoScripts),
        )
        .unwrap();
        let addr = server.local_addr();
        let mut b = Browser::with_prober(Prober::bind("127.0.0.1:0".parse().unwrap()).unwrap(), 30120);
        let key = b.ensure(&addr.to_string()).unwrap();
        b.ensure("203.0.113.1:9"); // nothing there (TEST-NET-3)
        b.ensure("QQQQQQ"); // a room with no rendezvous: not asked
        let t0 = Instant::now();
        let keep = vec![key.clone(), "203.0.113.1:9".into(), "QQQQQQ".into()];
        b.refresh(None, false, &keep, t0);
        let mut named = Vec::new();
        let t = Instant::now();
        while t.elapsed() < std::time::Duration::from_secs(3) && !matches!(b.get(&key).unwrap().status, Status::Up { .. }) {
            server.tick(Instant::now());
            std::thread::sleep(std::time::Duration::from_millis(5));
            named.extend(b.poll(Instant::now()));
        }
        let e = b.get(&key).unwrap();
        let Status::Up { info, .. } = &e.status else { panic!("{:?}", e.status) };
        assert_eq!((info.hostname.as_str(), info.password), ("unit", Some(true)));
        assert_eq!(verdict(&e.status, vimp_proto::PROTOCOL_VERSION), Verdict::Ok);
        assert!(named.contains(&(key.clone(), "unit".into())));
        assert_eq!(b.get("QQQQQQ").unwrap().status, Status::NotAsked);
        assert_eq!(b.get("203.0.113.1:9").unwrap().status, Status::Asking);
        b.poll(t0 + TIMEOUT);
        assert_eq!(b.get("203.0.113.1:9").unwrap().status, Status::NoAnswer("no answer".into()));
        b.refresh(None, false, std::slice::from_ref(&key), Instant::now());
        assert_eq!(b.entries.iter().filter(|e| !e.lan).count(), 1, "no longer saved: gone");
    }
}
