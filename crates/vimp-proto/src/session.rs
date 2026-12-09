//! The launcher's session handover: online play starts from the launcher only, as on FiveM.
//!
//! The launcher writes a session file (join a server, or host one with its settings) with a
//! random token and an expiry, and starts the game with `VIMP_SESSION=<token>` and
//! `VIMP_SESSION_FILE=<path>` (play.ps1 passes `VIMP_*` through). vimp.asi reads the file once,
//! deletes it, and goes online only if the token matches and the session has not expired.
//! Without one the game stays in story mode; vimp.ini's old `join=` / `host=` do nothing.
//!
//! The file is `key = value` lines; values hold no line breaks or control characters.

/// The environment variables the launcher sets.
pub const ENV_TOKEN: &str = "VIMP_SESSION";
pub const ENV_FILE: &str = "VIMP_SESSION_FILE";
/// A session must be taken within this long of being written (the game's start included).
pub const TTL_S: u64 = 600;
const HEADER: &str = "vimp-session 1";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HostSession {
    /// The UDP port to host on.
    pub port: u16,
    /// What the browser shows (empty / 0: vimp.ini's, else the listen server.cfg's).
    pub name: String,
    pub description: String,
    pub tags: String,
    pub gametype: String,
    pub icon: String,
    pub banner: String,
    pub max_players: u16,
    /// On the internet list (master list with `license_key`, rendezvous list with a service).
    pub listed: bool,
    pub license_key: String,
    /// Another master list (empty: vimp's / vimp.ini's).
    pub master: String,
    /// The server's password (empty: none, or the listen server.cfg's).
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionMode {
    /// Join `target` (`ip:port`, an address code or a room code).
    Join { target: String, password: String },
    Host(HostSession),
}

#[derive(Clone, PartialEq, Eq)]
pub struct Session {
    pub token: String,
    /// Unix seconds.
    pub expires: u64,
    pub mode: SessionMode,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Passwords and the listing key stay out of logs.
        let mode = match &self.mode {
            SessionMode::Join { .. } => "join",
            SessionMode::Host(_) => "host",
        };
        f.debug_struct("Session").field("mode", &mode).field("expires", &self.expires).finish_non_exhaustive()
    }
}

fn one(v: &str) -> String {
    v.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().trim().to_string()
}

/// A fresh token: 128 random bits (the standard library's per-process random hash keys), hex.
pub fn new_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::new();
    for i in 0..2u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(i);
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

/// Equal without an early exit (the token is compared to what a file says).
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl Session {
    pub fn new(mode: SessionMode, now_s: u64) -> Self {
        Self { token: new_token(), expires: now_s + TTL_S, mode }
    }

    pub fn encode(&self) -> String {
        let mut t = format!("{HEADER}\ntoken = {}\nexpires = {}\n", one(&self.token), self.expires);
        let mut kv = |k: &str, v: &str| t.push_str(&format!("{k} = {}\n", one(v)));
        match &self.mode {
            SessionMode::Join { target, password } => {
                kv("mode", "join");
                kv("target", target);
                kv("password", password);
            }
            SessionMode::Host(h) => {
                kv("mode", "host");
                kv("port", &h.port.to_string());
                kv("name", &h.name);
                kv("description", &h.description);
                kv("tags", &h.tags);
                kv("gametype", &h.gametype);
                kv("icon", &h.icon);
                kv("banner", &h.banner);
                kv("max_players", &h.max_players.to_string());
                kv("listed", if h.listed { "1" } else { "0" });
                kv("license_key", &h.license_key);
                kv("master", &h.master);
                kv("password", &h.password);
            }
        }
        t
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let mut lines = text.lines().map(|l| l.trim_start_matches('\u{feff}'));
        if lines.next().map(str::trim) != Some(HEADER) {
            return Err("not a vimp session file".into());
        }
        let mut m = std::collections::HashMap::new();
        for l in lines {
            if let Some((k, v)) = l.split_once('=') {
                m.insert(k.trim().to_ascii_lowercase(), one(v));
            }
        }
        let get = |k: &str| m.get(k).cloned().unwrap_or_default();
        let token = get("token");
        if token.len() < 16 {
            return Err("the session has no token".into());
        }
        let expires = get("expires").parse().map_err(|_| "the session has no expiry".to_string())?;
        let mode = match get("mode").as_str() {
            "join" => {
                let target = get("target");
                if target.is_empty() {
                    return Err("the session has nothing to join".into());
                }
                SessionMode::Join { target, password: get("password") }
            }
            "host" => SessionMode::Host(HostSession {
                port: get("port").parse().ok().filter(|p| *p != 0).ok_or("the session has no port to host on")?,
                name: get("name"),
                description: get("description"),
                tags: get("tags"),
                gametype: get("gametype"),
                icon: get("icon"),
                banner: get("banner"),
                max_players: get("max_players").parse().unwrap_or(0),
                listed: get("listed") == "1",
                license_key: get("license_key"),
                master: get("master"),
                password: get("password"),
            }),
            other => return Err(format!("unknown session mode {other:?}")),
        };
        Ok(Self { token, expires, mode })
    }

    /// May the game use it: the token the launcher passed, and not expired (nor dated further
    /// ahead than a fresh one: a clock gone wrong).
    pub fn check(&self, token: &str, now_s: u64) -> Result<(), String> {
        if !same(self.token.trim(), token.trim()) {
            return Err("the session is not this start's (token mismatch)".into());
        }
        if now_s >= self.expires {
            return Err(format!("the session expired {} s ago (start online play from the launcher again)", now_s - self.expires));
        }
        if self.expires > now_s + TTL_S + 60 {
            return Err("the session's expiry is too far ahead".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_checks() {
        let host = HostSession {
            port: 30121,
            name: "^5Ann's\nserver".into(),
            tags: "drift, eu".into(),
            max_players: 12,
            listed: true,
            license_key: "vimp_key".into(),
            password: "pw".into(),
            ..Default::default()
        };
        let s = Session::new(SessionMode::Host(host), 1_000);
        assert_eq!(s.token.len(), 32);
        assert_ne!(s.token, new_token(), "random");
        let back = Session::parse(&s.encode()).unwrap();
        let SessionMode::Host(h) = &back.mode else { panic!() };
        assert_eq!((h.name.as_str(), h.port, h.listed, h.license_key.as_str(), h.password.as_str()), ("^5Ann's server", 30121, true, "vimp_key", "pw"));
        assert!(back.check(&s.token, 1_000).is_ok());
        assert!(back.check(&s.token, 1_000 + TTL_S).unwrap_err().contains("expired"));
        assert!(back.check("0123456789abcdef0123456789abcdef", 1_000).unwrap_err().contains("token"));
        assert!(back.check(&s.token, 1_000 - TTL_S).unwrap_err().contains("ahead"));
        assert!(!format!("{back:?}").contains("vimp_key") && !format!("{back:?}").contains("pw"));
        let j = Session::new(SessionMode::Join { target: "203.0.113.5:30120".into(), password: String::new() }, 5);
        assert_eq!(Session::parse(&j.encode()).unwrap(), j);
    }

    #[test]
    fn bad_files() {
        assert!(Session::parse("join = 1.2.3.4").is_err());
        assert!(Session::parse("vimp-session 1\ntoken = short\nexpires = 9\nmode = join\ntarget = x\n").is_err());
        assert!(Session::parse("vimp-session 1\ntoken = 0123456789abcdef0\nexpires = 9\nmode = join\n").is_err());
        assert!(Session::parse("vimp-session 1\ntoken = 0123456789abcdef0\nexpires = 9\nmode = host\nport = 0\n").is_err());
        assert!(Session::parse("vimp-session 1\ntoken = 0123456789abcdef0\nexpires = 9\nmode = story\n").is_err());
    }
}
