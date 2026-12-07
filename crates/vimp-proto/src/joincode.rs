//! Join codes.
//!
//! - An address code is an IPv4 address and port in Crockford base32: 48 bits, ten
//!   characters shown as `XXXXX-XXXXX`. No server is needed to read it.
//! - A room code (six characters) is a random name a host registers with a rendezvous
//!   service (`vimp-server --rendezvous`); joining asks the service for the host's address
//!   and both sides punch a hole through their NATs (see vimp-net's `punch`).

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

fn digit(c: char) -> Option<u64> {
    let c = c.to_ascii_uppercase();
    let c = match c {
        'O' => '0',
        'I' | 'L' => '1',
        c => c,
    };
    ALPHABET.iter().position(|&a| a as char == c).map(|p| p as u64)
}

/// `ip:port` as a ten-character code (`XXXXX-XXXXX`).
pub fn encode_addr(addr: SocketAddrV4) -> String {
    let v = (u64::from(u32::from(*addr.ip())) << 16) | u64::from(addr.port());
    let mut s = String::with_capacity(11);
    for i in (0..10).rev() {
        s.push(ALPHABET[((v >> (5 * i)) & 31) as usize] as char);
        if i == 5 {
            s.push('-');
        }
    }
    s
}

/// Reads an address code; dashes, spaces and case do not matter, and O/I/L read as 0/1/1.
pub fn decode_addr(code: &str) -> Option<SocketAddrV4> {
    let digits: Vec<char> = code.chars().filter(|c| !matches!(c, '-' | ' ')).collect();
    if digits.len() != 10 {
        return None;
    }
    let mut v = 0u64;
    for c in digits {
        v = (v << 5) | digit(c)?;
    }
    if v >> 48 != 0 {
        return None;
    }
    let port = (v & 0xFFFF) as u16;
    if port == 0 {
        return None;
    }
    Some(SocketAddrV4::new(Ipv4Addr::from((v >> 16) as u32), port))
}

/// A six-character room code from 30 random bits.
pub fn room_code(bits: u32) -> String {
    (0..6).rev().map(|i| ALPHABET[((bits >> (5 * i)) & 31) as usize] as char).collect()
}

/// Is this a room code (six base32 characters)?
pub fn is_room_code(code: &str) -> bool {
    let c: Vec<char> = code.trim().chars().collect();
    c.len() == 6 && c.iter().all(|&ch| digit(ch).is_some())
}

/// Normalises a room code (upper case, O/I/L folded).
pub fn normalise_room(code: &str) -> Option<String> {
    if !is_room_code(code) {
        return None;
    }
    code.trim().chars().map(|c| digit(c).map(|d| ALPHABET[d as usize] as char)).collect()
}

/// What a user typed in the join box: `ip:port`, `host:port`-less IP (default port), an
/// address code, or a room code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoinTarget {
    Addr(SocketAddr),
    Room(String),
}

pub fn parse_join(text: &str, default_port: u16) -> Option<JoinTarget> {
    let t = text.trim();
    if let Ok(a) = t.parse::<SocketAddr>() {
        return Some(JoinTarget::Addr(a));
    }
    if let Ok(ip) = t.parse::<std::net::IpAddr>() {
        return Some(JoinTarget::Addr(SocketAddr::new(ip, default_port)));
    }
    if let Some(a) = decode_addr(t) {
        return Some(JoinTarget::Addr(SocketAddr::V4(a)));
    }
    normalise_room(t).map(JoinTarget::Room)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_codes_round_trip() {
        for (ip, port) in [([127, 0, 0, 1], 30120u16), ([192, 168, 1, 20], 1), ([255, 255, 255, 255], 65535), ([0, 0, 0, 0], 7)] {
            let a = SocketAddrV4::new(Ipv4Addr::from(ip), port);
            let code = encode_addr(a);
            assert_eq!(code.len(), 11);
            assert_eq!(decode_addr(&code), Some(a), "{code}");
            assert_eq!(decode_addr(&code.to_lowercase().replace('-', " ")), Some(a));
        }
        assert_eq!(decode_addr("00000-00000"), None, "port 0");
        assert_eq!(decode_addr("ZZZZZ-ZZZZZ"), None, "more than 48 bits");
        assert_eq!(decode_addr("ABC"), None);
        assert_eq!(decode_addr("UUUUU-UUUUU"), None, "U is not a digit");
    }

    #[test]
    fn join_text_is_understood() {
        assert_eq!(parse_join("127.0.0.1:30120", 1), Some(JoinTarget::Addr("127.0.0.1:30120".parse().unwrap())));
        assert_eq!(parse_join(" 10.0.0.2 ", 30120), Some(JoinTarget::Addr("10.0.0.2:30120".parse().unwrap())));
        let code = encode_addr("10.1.2.3:4000".parse().unwrap());
        assert_eq!(parse_join(&code, 1), Some(JoinTarget::Addr("10.1.2.3:4000".parse().unwrap())));
        assert_eq!(parse_join("abc12o", 1), Some(JoinTarget::Room("ABC120".into())));
        assert_eq!(parse_join("nope!", 1), None);
        assert_eq!(room_code(0), "000000");
        assert_eq!(room_code(u32::MAX).len(), 6);
    }
}
