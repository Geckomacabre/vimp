//! Room codes and UDP hole punching through a rendezvous service.
//!
//! The protocol is plain text in out-of-band packets (`\xFF\xFF\xFF\xFF` + text):
//!
//! - host -> service: `rv register <secret>`; the service answers
//!   `rv registered <CODE> <host public addr>`. The host says it again every 20 s, which also
//!   keeps its NAT mapping open; a room not refreshed for 60 s is forgotten.
//! - client -> service: `rv lookup <CODE>`; the service answers `rv found <CODE> <host addr>`
//!   (or `rv unknown <CODE>`) and tells the host `rv peer <client public addr>`.
//! - Both then send punch packets to each other for a few seconds; the client connects as
//!   usual. On the same LAN, or with a forwarded port, the punches are simply not needed.
//! - Public server list (opt-in): a host registers with `rv register <secret> public`; a
//!   browser asks `rv list <page>` padded to [`LIST_PAD`] bytes and gets
//!   `rv servers <page> <more 0|1> <CODE@addr>...` (at most [`LIST_PAGE`] a page, so an answer is
//!   never larger than its question). Browsers then ask each host for its status, and join by
//!   room code. Old services ignore the extra word and `rv list`; old hosts are never listed.
//!
//! The service is `vimp-server --rendezvous <addr>`; any public host can run it.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use crate::{Event, Host};

pub const ROOM_TTL: Duration = Duration::from_secs(60);
pub const REFRESH: Duration = Duration::from_secs(20);
/// A list request is padded to this many bytes; a page answer stays below it.
pub const LIST_PAD: usize = 640;
pub const LIST_PAGE: usize = 20;
/// Most public rooms listed from one IP address.
pub const PUBLIC_PER_IP: usize = 3;

struct Room {
    host: SocketAddr,
    secret: String,
    seen: Instant,
    public: bool,
}

/// The `rv list` request for `page`, padded.
pub fn list_query(page: u32) -> String {
    let mut q = format!("rv list {page} ");
    while q.len() < LIST_PAD {
        q.push(' ');
    }
    q
}

/// The rendezvous service's state: rooms by code.
pub struct Rendezvous {
    rooms: HashMap<String, Room>,
    rng: u64,
}

impl Default for Rendezvous {
    fn default() -> Self {
        Self::new(0x5EED)
    }
}

impl Rendezvous {
    pub fn new(seed: u64) -> Self {
        Self { rooms: HashMap::new(), rng: seed ^ 0xA076_1D64_78BD_642F }
    }

    fn fresh_code(&mut self) -> String {
        loop {
            self.rng = self.rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let code = vimp_code((self.rng >> 33) as u32);
            if !self.rooms.contains_key(&code) {
                return code;
            }
        }
    }

    /// Handles one out-of-band text from `from`; returns the replies to send.
    pub fn handle(&mut self, from: SocketAddr, text: &str, now: Instant) -> Vec<(SocketAddr, String)> {
        self.rooms.retain(|_, r| now.saturating_duration_since(r.seen) < ROOM_TTL);
        let mut it = text.split_whitespace();
        if it.next() != Some("rv") {
            return Vec::new();
        }
        match (it.next(), it.next()) {
            (Some("list"), page) => {
                if text.len() < LIST_PAD {
                    return Vec::new(); // unpadded: no answer larger than the question
                }
                let page: usize = page.and_then(|p| p.parse().ok()).unwrap_or(0);
                let mut rooms: Vec<(&String, &Room)> = self.rooms.iter().filter(|(_, r)| r.public).collect();
                rooms.sort_by(|a, b| a.0.cmp(b.0));
                let from_i = page.saturating_mul(LIST_PAGE);
                let more = rooms.len() > from_i + LIST_PAGE;
                let list: Vec<String> = rooms.iter().skip(from_i).take(LIST_PAGE).map(|(c, r)| format!("{c}@{}", r.host)).collect();
                vec![(from, format!("rv servers {page} {} {}", u8::from(more), list.join(" ")).trim_end().to_string())]
            }
            (Some("register"), Some(secret)) => {
                let public = it.next() == Some("public")
                    && self.rooms.values().filter(|r| r.public && r.host.ip() == from.ip() && !(r.host == from && r.secret == secret)).count() < PUBLIC_PER_IP;
                let secret: String = secret.chars().take(64).collect();
                // The same host and secret keep their code.
                let existing = self.rooms.iter().find(|(_, r)| r.secret == secret && r.host == from).map(|(c, _)| c.clone());
                let code = match existing {
                    Some(c) => c,
                    None => {
                        if self.rooms.len() >= 100_000 {
                            return vec![(from, "rv full".into())];
                        }
                        self.fresh_code()
                    }
                };
                self.rooms.insert(code.clone(), Room { host: from, secret, seen: now, public });
                vec![(from, format!("rv registered {code} {from}"))]
            }
            (Some("lookup"), Some(code)) => {
                let code = vimp_proto_normalise(code);
                match self.rooms.get(&code) {
                    Some(r) => vec![(from, format!("rv found {code} {}", r.host)), (r.host, format!("rv peer {from}"))],
                    None => vec![(from, format!("rv unknown {code}"))],
                }
            }
            _ => Vec::new(),
        }
    }

    pub fn rooms(&self) -> usize {
        self.rooms.len()
    }

    /// Runs the service on `host` until `stop` returns true (blocking; for the binary).
    pub fn serve(&mut self, host: &mut Host, mut stop: impl FnMut() -> bool) {
        while !stop() {
            let now = Instant::now();
            host.update(now);
            while let Some(e) = host.poll() {
                if let Event::Oob(from, data) = e {
                    let text = String::from_utf8_lossy(&data).into_owned();
                    for (to, reply) in self.handle(from, &text, now) {
                        host.send_oob(to, reply.as_bytes());
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn vimp_code(bits: u32) -> String {
    const A: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    (0..6).rev().map(|i| A[((bits >> (5 * i)) & 31) as usize] as char).collect()
}

fn vimp_proto_normalise(code: &str) -> String {
    code.trim()
        .chars()
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect()
}

/// What a reply from the service says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RvReply {
    Registered { code: String, public: SocketAddr },
    Found { code: String, host: SocketAddr },
    Unknown { code: String },
    Peer { addr: SocketAddr },
    /// A page of the public list: (room code, host address).
    Servers { page: u32, more: bool, rooms: Vec<(String, SocketAddr)> },
}

pub fn parse_reply(text: &str) -> Option<RvReply> {
    let mut it = text.split_whitespace();
    if it.next()? != "rv" {
        return None;
    }
    match it.next()? {
        "registered" => Some(RvReply::Registered { code: it.next()?.into(), public: it.next()?.parse().ok()? }),
        "found" => Some(RvReply::Found { code: it.next()?.into(), host: it.next()?.parse().ok()? }),
        "unknown" => Some(RvReply::Unknown { code: it.next()?.into() }),
        "peer" => Some(RvReply::Peer { addr: it.next()?.parse().ok()? }),
        "servers" => {
            let page = it.next()?.parse().ok()?;
            let more = it.next()? == "1";
            let rooms = it
                .filter_map(|e| {
                    let (c, a) = e.split_once('@')?;
                    Some((c.to_string(), a.parse().ok()?))
                })
                .collect();
            Some(RvReply::Servers { page, more, rooms })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rooms_register_and_resolve() {
        let mut rv = Rendezvous::new(1);
        let host: SocketAddr = "203.0.113.5:40000".parse().unwrap();
        let client: SocketAddr = "198.51.100.7:5555".parse().unwrap();
        let t = Instant::now();
        let r = rv.handle(host, "rv register s3cret", t);
        let Some(RvReply::Registered { code, public }) = parse_reply(&r[0].1) else { panic!("{r:?}") };
        assert_eq!(public, host);
        assert_eq!(code.len(), 6);
        // Refreshing keeps the code.
        let again = rv.handle(host, "rv register s3cret", t + REFRESH);
        assert_eq!(parse_reply(&again[0].1), Some(RvReply::Registered { code: code.clone(), public: host }));
        let r = rv.handle(client, &format!("rv lookup {}", code.to_lowercase()), t + REFRESH);
        assert_eq!(parse_reply(&r[0].1), Some(RvReply::Found { code: code.clone(), host }));
        assert_eq!(r[1], (host, format!("rv peer {client}")));
        // Expired.
        let r = rv.handle(client, &format!("rv lookup {code}"), t + REFRESH + ROOM_TTL);
        assert_eq!(parse_reply(&r[0].1), Some(RvReply::Unknown { code }));
        assert_eq!(rv.rooms(), 0);
        assert!(rv.handle(client, "hello", t).is_empty());
    }

    #[test]
    fn public_list_is_opt_in_paged_and_small() {
        let mut rv = Rendezvous::new(2);
        let t = Instant::now();
        let browser: SocketAddr = "198.51.100.9:7000".parse().unwrap();
        let host = |i: u8, p: u16| -> SocketAddr { format!("203.0.113.{i}:{p}").parse().unwrap() };
        // Old hosts (no word) and hosts that did not opt in are not listed.
        rv.handle(host(1, 1), "rv register a", t);
        let list = |rv: &mut Rendezvous, page: u32| match parse_reply(&rv.handle(browser, &list_query(page), t)[0].1) {
            Some(RvReply::Servers { page: p, more, rooms }) => {
                assert_eq!(p, page);
                (more, rooms)
            }
            r => panic!("{r:?}"),
        };
        assert_eq!(list(&mut rv, 0), (false, vec![]));
        // An unpadded request gets nothing (no amplification).
        assert!(rv.handle(browser, "rv list 0", t).is_empty());
        // 45 public hosts from 15 addresses (three each), plus a fourth from one address: capped.
        for i in 0..15u8 {
            for p in 0..3u16 {
                rv.handle(host(10 + i, 30120 + p), &format!("rv register s{i}-{p} public"), t);
            }
        }
        rv.handle(host(10, 39999), "rv register extra public", t);
        let (more0, r0) = list(&mut rv, 0);
        let (more1, r1) = list(&mut rv, 1);
        let (more2, r2) = list(&mut rv, 2);
        assert!(more0 && more1 && !more2);
        assert_eq!((r0.len(), r1.len(), r2.len()), (LIST_PAGE, LIST_PAGE, 5));
        let all: Vec<_> = r0.iter().chain(&r1).chain(&r2).collect();
        assert!(!all.iter().any(|(_, a)| *a == host(10, 39999)), "a fourth room from one IP is not listed");
        assert!(!all.iter().any(|(_, a)| *a == host(1, 1)));
        // Every page answer is smaller than the question.
        for p in 0..3 {
            assert!(rv.handle(browser, &list_query(p), t)[0].1.len() < LIST_PAD);
        }
        // Refreshing keeps a listed room listed (it does not count against itself).
        rv.handle(host(10, 30120), "rv register s0-0 public", t + REFRESH);
        let (_, r0b) = list(&mut rv, 0);
        assert_eq!(r0b.len(), LIST_PAGE);
        // A code from the list resolves like any room code.
        let (code, addr) = r0[0].clone();
        let r = rv.handle(browser, &format!("rv lookup {code}"), t);
        assert_eq!(parse_reply(&r[0].1), Some(RvReply::Found { code, host: addr }));
    }
}
