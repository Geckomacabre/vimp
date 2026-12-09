//! The master list (`master/` in the repo, a Cloudflare Worker): what a server sends in its
//! heartbeat, what the launcher reads from `GET /servers`, and join links
//! (`vimp://join/<id>`, `https://<master>/join/<id>`). Pure data: the HTTP is done by vimp-server
//! and the launcher.

use serde_json::{Value, json};

use crate::status::{self, MAX_DESC, MAX_GAMETYPE, MAX_NAME, clean, clean_url, parse_tags};

/// The master list everyone uses unless told otherwise (`sv_master`, the launcher's `master_url`).
// TODO: set to the deployed Worker's address (`npx wrangler deploy` in master/ prints it).
pub const DEFAULT_MASTER: &str = "https://vimp-master.ACCOUNT.workers.dev";

/// Seconds between heartbeats unless the master asks for another interval (bounded to
/// [`MIN_INTERVAL_S`]..=[`MAX_INTERVAL_S`]).
pub const HEARTBEAT_S: u64 = 60;
pub const MIN_INTERVAL_S: u64 = 30;
pub const MAX_INTERVAL_S: u64 = 600;
/// Longest locale (`en-US`) and version carried.
pub const MAX_LOCALE: usize = 16;
pub const MAX_VERSION: usize = 32;
/// The scheme of join links the launcher opens.
pub const SCHEME: &str = "vimp";
/// Join ids: seven characters of this alphabet (never a room or address code).
pub const ID_ALPHABET: &str = "23456789abcdefghjkmnpqrstuvwxyz";
pub const ID_LEN: usize = 7;

/// Is `url` a master address to use? https, or http to this PC (testing with `wrangler dev`).
/// Returns it without trailing slashes.
pub fn normalise_master(url: &str) -> Option<String> {
    let u = url.trim().trim_end_matches('/');
    let l = u.to_ascii_lowercase();
    let host = l.strip_prefix("https://").or_else(|| l.strip_prefix("http://").filter(|h| h.starts_with("127.0.0.1") || h.starts_with("localhost")))?;
    let host = host.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() || u.contains(char::is_whitespace) || u.contains(['?', '#', '@']) || u.chars().any(char::is_control) {
        return None;
    }
    Some(u.to_string())
}

/// A master's host (and port), lower case.
fn host_of(url: &str) -> Option<String> {
    let l = url.trim().to_ascii_lowercase();
    let rest = l.strip_prefix("https://").or_else(|| l.strip_prefix("http://"))?;
    let h = rest.split(['/', '?', '#']).next()?;
    (!h.is_empty()).then(|| h.to_string())
}

pub fn is_join_id(id: &str) -> bool {
    id.len() == ID_LEN && id.chars().all(|c| ID_ALPHABET.contains(c))
}

/// The join id in a link: `vimp://join/<id>` (the URL scheme; what Windows passes the launcher),
/// or `https://<master>/join/<id>` when its host is `master`'s. Any other host is refused: an id
/// is always looked up on the player's own master.
pub fn join_id(text: &str, master: &str) -> Option<String> {
    let t = text.trim().trim_matches('"');
    let lower = t.to_ascii_lowercase();
    let path = if let Some(rest) = lower.strip_prefix("vimp://") {
        rest.to_string()
    } else if let Some(rest) = lower.strip_prefix("vimp:") {
        rest.to_string()
    } else {
        let host = host_of(&lower)?;
        if Some(host.clone()) != host_of(master) {
            return None;
        }
        let rest = lower.split_once("://")?.1;
        rest[host.len()..].trim_start_matches('/').to_string()
    };
    let path = path.split(['?', '#']).next().unwrap_or("");
    let id = path.trim_matches('/').strip_prefix("join/")?.trim_end_matches('/');
    is_join_id(id).then(|| id.to_string())
}

pub fn servers_url(master: &str, page: u32, per: u32) -> String {
    format!("{}/servers?page={page}&per={per}", master.trim_end_matches('/'))
}

pub fn join_url(master: &str, id: &str) -> String {
    format!("{}/join/{id}", master.trim_end_matches('/'))
}

pub fn heartbeat_url(master: &str) -> String {
    format!("{}/heartbeat", master.trim_end_matches('/'))
}

/// What a server sends every minute.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Heartbeat {
    pub port: u16,
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub gametype: String,
    pub icon: String,
    pub banner: String,
    pub clients: u16,
    pub max_clients: u16,
    pub protocol: u16,
    pub locale: String,
    pub version: String,
    pub password: bool,
}

impl Heartbeat {
    /// The body, with the key (never logged; see vimp-server's `master`).
    pub fn to_json(&self, key: &str) -> String {
        json!({
            "key": key,
            "port": self.port,
            "name": clean(&self.name, MAX_NAME),
            "description": clean(&self.description, MAX_DESC),
            "tags": self.tags.iter().map(|t| clean(&t.replace(',', " "), status::MAX_TAG)).filter(|t| !t.is_empty()).take(status::MAX_TAGS).collect::<Vec<_>>(),
            "gametype": clean(&self.gametype, MAX_GAMETYPE),
            "icon": clean_url(&self.icon),
            "banner": clean_url(&self.banner),
            "clients": self.clients.min(self.max_clients.max(1)),
            "maxClients": self.max_clients.clamp(1, 1024),
            "protocol": self.protocol,
            "locale": clean_locale(&self.locale),
            "version": clean(&self.version, MAX_VERSION),
            "password": self.password,
        })
        .to_string()
    }

    /// The body that unlists the server at once (it is shutting down).
    pub fn bye_json(key: &str, port: u16) -> String {
        json!({ "key": key, "port": port, "bye": true }).to_string()
    }
}

/// A locale like `en-US`, else nothing.
pub fn clean_locale(s: &str) -> String {
    let s = s.trim();
    let ok = (2..=MAX_LOCALE).contains(&s.len())
        && s.split('-').enumerate().all(|(i, p)| if i == 0 { (2..=3).contains(&p.len()) && p.chars().all(|c| c.is_ascii_alphabetic()) } else { (2..=8).contains(&p.len()) && p.chars().all(|c| c.is_ascii_alphanumeric()) });
    if ok { s.to_string() } else { String::new() }
}

/// The master's answer to a heartbeat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeartbeatReply {
    Listed { id: String, join_url: String, interval_s: u64 },
    Unlisted,
}

/// Reads a heartbeat answer (2xx) or an error answer's message.
pub fn parse_heartbeat_reply(body: &str) -> Result<HeartbeatReply, String> {
    let v: Value = serde_json::from_str(body).map_err(|_| "the master's answer is not JSON".to_string())?;
    if let Some(e) = v.get("error").and_then(Value::as_str) {
        return Err(clean(e, 200));
    }
    if v.get("listed").and_then(Value::as_bool) != Some(true) {
        return Ok(HeartbeatReply::Unlisted);
    }
    let id = v.get("id").and_then(Value::as_str).filter(|i| is_join_id(i)).ok_or("the master's answer has no join id")?.to_string();
    let join_url = v.get("joinUrl").and_then(Value::as_str).map(clean_url).unwrap_or_default();
    let interval_s = v.get("interval").and_then(Value::as_u64).unwrap_or(HEARTBEAT_S).clamp(MIN_INTERVAL_S, MAX_INTERVAL_S);
    Ok(HeartbeatReply::Listed { id, join_url, interval_s })
}


/// A server on the master list (every field cleaned as a status answer's would be).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub id: String,
    pub addr: std::net::SocketAddrV4,
    pub info: status::ServerInfo,
    pub locale: String,
}

/// A page of `GET /servers`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListPage {
    pub page: u32,
    pub pages: u32,
    pub total: u32,
    pub servers: Vec<Listed>,
}

/// Most servers read from one page (the master sends at most 200).
pub const MAX_PER_PAGE: usize = 200;

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn n(v: &Value, k: &str) -> u16 {
    v.get(k).and_then(Value::as_u64).map_or(0, |x| u16::try_from(x).unwrap_or(u16::MAX))
}

/// One server of the list; None if its id or address is not valid (it is skipped).
fn listed(v: &Value) -> Option<Listed> {
    let id = s(v, "id");
    if !is_join_id(id) {
        return None;
    }
    let addr: std::net::SocketAddrV4 = s(v, "address").parse().ok()?;
    if addr.port() == 0 || addr.ip().is_unspecified() || addr.ip().is_broadcast() || addr.ip().is_multicast() {
        return None;
    }
    let tags = match v.get("tags") {
        Some(Value::Array(a)) => parse_tags(&a.iter().filter_map(Value::as_str).map(|t| t.replace(',', " ")).collect::<Vec<_>>().join(",")),
        Some(Value::String(t)) => parse_tags(t),
        _ => Vec::new(),
    };
    let max_clients = n(v, "maxClients");
    let info = status::ServerInfo {
        hostname: clean(s(v, "name"), MAX_NAME),
        clients: n(v, "clients").min(max_clients),
        max_clients,
        protocol: v.get("protocol").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok()),
        challenge: String::new(),
        password: v.get("password").and_then(Value::as_bool),
        version: clean(s(v, "version"), MAX_VERSION),
        description: clean(s(v, "description"), MAX_DESC),
        tags,
        gametype: clean(s(v, "gametype"), MAX_GAMETYPE),
        icon: clean_url(s(v, "icon")),
        banner: clean_url(s(v, "banner")),
        players: Vec::new(),
        mods: Vec::new(),
    };
    Some(Listed { id: id.to_string(), addr, info, locale: clean_locale(s(v, "locale")) })
}

/// Reads a page of `GET /servers`; bad entries are skipped, not fatal.
pub fn parse_list(body: &str) -> Result<ListPage, String> {
    let v: Value = serde_json::from_str(body).map_err(|_| "the master's list is not JSON".to_string())?;
    if let Some(e) = v.get("error").and_then(Value::as_str) {
        return Err(clean(e, 200));
    }
    let servers = v.get("servers").and_then(Value::as_array).ok_or("the master's list has no servers")?;
    let u = |k: &str| v.get(k).and_then(Value::as_u64).map_or(0, |x| u32::try_from(x).unwrap_or(u32::MAX));
    Ok(ListPage { page: u("page"), pages: u("pages").max(1), total: u("total"), servers: servers.iter().take(MAX_PER_PAGE).filter_map(listed).collect() })
}

/// Reads `GET /join/<id>`'s JSON: the server's address, or the master's reason.
pub fn parse_join(body: &str) -> Result<std::net::SocketAddrV4, String> {
    let v: Value = serde_json::from_str(body).map_err(|_| "the master's answer is not JSON".to_string())?;
    if let Some(e) = v.get("error").and_then(Value::as_str) {
        return Err(clean(e, 200));
    }
    let a: std::net::SocketAddrV4 = s(&v, "address").parse().map_err(|_| "the master's answer has no address".to_string())?;
    if a.port() == 0 || a.ip().is_unspecified() {
        return Err("the master's answer has no address".into());
    }
    Ok(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: &str = "https://vimp-master.example.workers.dev";

    #[test]
    fn masters() {
        assert_eq!(normalise_master(" https://m.example.dev/ ").as_deref(), Some("https://m.example.dev"));
        assert_eq!(normalise_master("http://127.0.0.1:8787").as_deref(), Some("http://127.0.0.1:8787"));
        assert_eq!(normalise_master("http://m.example.dev"), None, "plain http only to this PC");
        assert_eq!(normalise_master("https://"), None);
        assert_eq!(normalise_master("https://user@evil.example"), None);
        assert_eq!(normalise_master("ftp://m.example.dev"), None);
        assert!(normalise_master(DEFAULT_MASTER).is_some());
    }

    #[test]
    fn join_links() {
        assert_eq!(join_id("vimp://join/5ar4hhx", M).as_deref(), Some("5ar4hhx"));
        assert_eq!(join_id("\"vimp://join/5AR4HHX/\"", M).as_deref(), Some("5ar4hhx"), "as Windows passes it");
        assert_eq!(join_id("vimp:join/5ar4hhx", M).as_deref(), Some("5ar4hhx"));
        assert_eq!(join_id("https://vimp-master.example.workers.dev/join/5ar4hhx", M).as_deref(), Some("5ar4hhx"));
        assert_eq!(join_id("https://VIMP-MASTER.example.workers.dev/join/5ar4hhx?x=1", M).as_deref(), Some("5ar4hhx"));
        assert_eq!(join_id("https://evil.example/join/5ar4hhx", M), None, "another host is not asked");
        assert_eq!(join_id("https://vimp-master.example.workers.dev.evil.example/join/5ar4hhx", M), None);
        assert_eq!(join_id("vimp://join/5ar4hh", M), None, "six characters: a room code");
        assert_eq!(join_id("vimp://join/0ar4hhx", M), None, "0 is not in the alphabet");
        assert_eq!(join_id("vimp://join/5ar4hhx/../keys", M), None);
        assert_eq!(join_id("vimp://host/5ar4hhx", M), None);
        assert_eq!(join_id("5ar4hhx", M), None, "a bare id is not a link");
        assert_eq!(join_id("203.0.113.5:30120", M), None);
        assert_eq!(join_url(M, "5ar4hhx"), "https://vimp-master.example.workers.dev/join/5ar4hhx");
    }

    #[test]
    fn heartbeat_body_is_clean() {
        let hb = Heartbeat {
            port: 30120,
            name: "^5Vice\u{0}\nNights".into(),
            tags: vec!["a,b".into(), "".into()],
            icon: "javascript:x".into(),
            clients: 40,
            max_clients: 32,
            protocol: 7,
            locale: "en-US".into(),
            ..Default::default()
        };
        let v: Value = serde_json::from_str(&hb.to_json("vimp_k")).unwrap();
        assert_eq!(v["key"], "vimp_k");
        assert_eq!(v["name"], "^5Vice  Nights");
        assert_eq!(v["tags"], json!(["a b"]));
        assert_eq!(v["icon"], "");
        assert_eq!((v["clients"].as_u64(), v["maxClients"].as_u64()), (Some(32), Some(32)));
        assert_eq!(v["locale"], "en-US");
        assert_eq!(clean_locale("<script>"), "");
        assert_eq!(clean_locale("pt-BR"), "pt-BR");
        let bye: Value = serde_json::from_str(&Heartbeat::bye_json("vimp_k", 30121)).unwrap();
        assert_eq!((bye["bye"].as_bool(), bye["port"].as_u64()), (Some(true), Some(30121)));
    }

    #[test]
    fn heartbeat_replies() {
        let r = parse_heartbeat_reply(r#"{"listed":true,"id":"5ar4hhx","joinUrl":"https://m.example/join/5ar4hhx","interval":5}"#).unwrap();
        assert_eq!(r, HeartbeatReply::Listed { id: "5ar4hhx".into(), join_url: "https://m.example/join/5ar4hhx".into(), interval_s: MIN_INTERVAL_S });
        assert_eq!(parse_heartbeat_reply(r#"{"listed":false}"#), Ok(HeartbeatReply::Unlisted));
        assert_eq!(parse_heartbeat_reply(r#"{"error":"key: unknown\u0007"}"#), Err("key: unknown".into()));
        assert!(parse_heartbeat_reply("<html>").is_err());
        assert!(parse_heartbeat_reply(r#"{"listed":true,"id":"../x"}"#).is_err());
    }

    #[test]
    fn list_pages() {
        let body = r#"{"page":1,"per":100,"total":3,"pages":2,"servers":[
            {"id":"5ar4hhx","address":"203.0.113.10:30120","name":"Vice\u0001 Nights","description":"Races","tags":["racing","eu"],"gametype":"Racing","icon":"https://example.com/i.png","banner":"file:///x","clients":50,"maxClients":32,"protocol":7,"locale":"en-US","version":"0.1.0","password":true,"lastSeen":3},
            {"id":"bad","address":"203.0.113.11:30120","name":"no id"},
            {"id":"6bs5jjy","address":"not an address","name":"no address"},
            {"id":"7ct6kkz","address":"0.0.0.0:30120","name":"zero"},
            {"id":"8du7mmq","address":"198.51.100.4:30121","name":"Minimal"}
        ]}"#;
        let p = parse_list(body).unwrap();
        assert_eq!((p.page, p.pages, p.total, p.servers.len()), (1, 2, 3, 2));
        let a = &p.servers[0];
        assert_eq!((a.id.as_str(), a.addr.to_string().as_str()), ("5ar4hhx", "203.0.113.10:30120"));
        assert_eq!(a.info.hostname, "Vice  Nights");
        assert_eq!(a.info.tags, ["racing", "eu"]);
        assert_eq!((a.info.icon.as_str(), a.info.banner.as_str()), ("https://example.com/i.png", ""));
        assert_eq!((a.info.clients, a.info.max_clients, a.info.protocol, a.info.password), (32, 32, Some(7), Some(true)));
        assert_eq!(a.locale, "en-US");
        let b = &p.servers[1];
        assert_eq!((b.info.hostname.as_str(), b.info.protocol, b.info.password), ("Minimal", None, None));
        assert!(parse_list(r#"{"error":"too many requests"}"#).unwrap_err().contains("too many"));
        assert!(parse_list("[]").is_err());
        assert!(parse_list("nope").is_err());
        assert_eq!(servers_url(&format!("{M}/"), 2, 100), format!("{M}/servers?page=2&per=100"));
    }

    #[test]
    fn join_answers() {
        assert_eq!(parse_join(r#"{"id":"5ar4hhx","address":"203.0.113.10:30120"}"#), Ok("203.0.113.10:30120".parse().unwrap()));
        assert!(parse_join(r#"{"id":"5ar4hhx","error":"offline: the server is not running right now"}"#).unwrap_err().contains("offline"));
        assert!(parse_join(r#"{"address":"[::1]:5"}"#).is_err());
    }
}
