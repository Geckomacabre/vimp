//! The server status query: Quake/FiveM's `getinfo` in an out-of-band packet
//! (`\xFF\xFF\xFF\xFF` + text), answered on the server's own UDP port.
//!
//! - query: `getinfo <challenge>`, optionally padded with spaces (the launcher pads it to
//!   [`QUERY_PAD`] bytes so the answer is never larger than the question);
//! - answer: `infoResponse\n\hostname\..\clients\..\sv_maxclients\..\protocol\..\challenge\..`
//!   followed by newer keys (`needpass`, `vimp`). The first five keys and their order are the
//!   same as every vimp server has sent since the start; readers skip keys they do not know, so
//!   old servers and new launchers (and the other way round) still understand each other.
//! - the server browser's details (`desc`, `tags`, `gametype`, `icon`, `banner`, `players`,
//!   `mods`) follow, as many as fit in the question's size: an answer is never larger than its
//!   question. Old launchers pad to [`QUERY_PAD`] and get (almost) none of them; the launcher
//!   pads to [`QUERY_PAD_FULL`] and gets them all, player and mod lists cut to what fits. Old
//!   servers ignore the larger padding.

/// The query's first word.
pub const QUERY: &str = "getinfo";
/// The answer's first line.
pub const RESPONSE: &str = "infoResponse";
/// The launcher pads its query to this many bytes (an answer is shorter).
pub const QUERY_PAD: usize = 240;
/// The launcher's query with room for the browser's details (one unfragmented UDP datagram).
pub const QUERY_PAD_FULL: usize = 1200;
/// Longest description, tag, game type and image address carried; most tags.
pub const MAX_DESC: usize = 180;
pub const MAX_TAG: usize = 24;
pub const MAX_TAGS: usize = 12;
pub const MAX_GAMETYPE: usize = 32;
pub const MAX_URL: usize = 200;
/// Longest player name and resource name in the lists.
pub const MAX_LIST_ITEM: usize = 32;
/// Longest host name and challenge carried (characters).
pub const MAX_NAME: usize = 64;
pub const MAX_CHALLENGE: usize = 32;

/// What a server says about itself. `None`: an older server that does not send that key.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServerInfo {
    pub hostname: String,
    pub clients: u16,
    pub max_clients: u16,
    pub protocol: Option<u16>,
    pub challenge: String,
    /// A password is needed to join.
    pub password: Option<bool>,
    /// The server's vimp build (crate version), empty if not sent.
    pub version: String,
    /// What the host says about it (`sv_projectDesc`), empty if not sent.
    pub description: String,
    /// Short tags (`sets tags "a, b"`).
    pub tags: Vec<String>,
    /// The game mode (`sets gametype`).
    pub gametype: String,
    /// Image addresses (http/https), empty if none.
    pub icon: String,
    pub banner: String,
    /// The players' names (cut to what fits; `clients` is the real count).
    pub players: Vec<String>,
    /// The server's resources (cut to what fits).
    pub mods: Vec<String>,
}

/// A tag or list item: cleaned, without the list's separator.
fn item(s: &str, max: usize, sep: char) -> String {
    clean(&s.replace(sep, " "), max)
}

/// An image address: http(s) only, else nothing.
pub fn clean_url(s: &str) -> String {
    let u = clean(s, MAX_URL);
    let l = u.to_ascii_lowercase();
    if (l.starts_with("https://") || l.starts_with("http://")) && !u.contains(char::is_whitespace) { u } else { String::new() }
}

/// Tags from `"a, b , c"`: cleaned, at most [`MAX_TAGS`].
pub fn parse_tags(s: &str) -> Vec<String> {
    s.split(',').map(|t| item(t, MAX_TAG, ',')).filter(|t| !t.is_empty()).take(MAX_TAGS).collect()
}

/// The status query with room for the browser's details.
pub fn query_full(challenge: &str) -> String {
    let mut q = query(challenge);
    while q.len() < QUERY_PAD_FULL {
        q.push(' ');
    }
    q
}

/// Info-string values cannot hold `\` or line breaks; long ones are cut.
pub fn clean(s: &str, max: usize) -> String {
    s.chars().map(|c| if c == '\\' || c.is_control() { ' ' } else { c }).take(max).collect::<String>().trim().to_string()
}

/// The query text for `challenge`, padded to [`QUERY_PAD`] bytes.
pub fn query(challenge: &str) -> String {
    let mut q = format!("{QUERY} {}", clean(challenge, MAX_CHALLENGE).replace(' ', ""));
    if q.len() < QUERY_PAD {
        q.push(' ');
        while q.len() < QUERY_PAD {
            q.push(' ');
        }
    }
    q
}

/// The challenge of a query text, or None if it is not a status query.
pub fn parse_query(text: &str) -> Option<String> {
    let mut it = text.split(' ');
    if it.next()? != QUERY {
        return None;
    }
    Some(clean(it.next().unwrap_or(""), MAX_CHALLENGE))
}

impl ServerInfo {
    /// The answer to a [`QUERY_PAD`] question. Values are cleaned, so the answer always parses back.
    pub fn encode(&self) -> String {
        self.encode_within(QUERY_PAD)
    }

    /// The answer, with as many of the browser's details as fit in `limit` bytes (the size of
    /// the question: see the module docs).
    pub fn encode_within(&self, limit: usize) -> String {
        let mut s = self.encode_basic();
        let add = |s: &mut String, k: &str, v: String| {
            if !v.is_empty() && s.len() + k.len() + v.len() + 2 <= limit {
                s.push_str(&format!("\\{k}\\{v}"));
            }
        };
        add(&mut s, "desc", clean(&self.description, MAX_DESC));
        let tags: Vec<String> = self.tags.iter().map(|t| item(t, MAX_TAG, ',')).filter(|t| !t.is_empty()).take(MAX_TAGS).collect();
        add(&mut s, "tags", tags.join(","));
        add(&mut s, "gametype", clean(&self.gametype, MAX_GAMETYPE));
        add(&mut s, "icon", clean_url(&self.icon));
        add(&mut s, "banner", clean_url(&self.banner));
        // Lists: whole items, as many as fit.
        for (k, list, sep) in [("players", &self.players, '|'), ("mods", &self.mods, ',')] {
            let mut v = String::new();
            for it in list.iter().map(|n| item(n, MAX_LIST_ITEM, sep)).filter(|n| !n.is_empty()) {
                let more = if v.is_empty() { it.len() } else { it.len() + 1 };
                if s.len() + k.len() + 2 + v.len() + more > limit {
                    break;
                }
                if !v.is_empty() {
                    v.push(sep);
                }
                v.push_str(&it);
            }
            add(&mut s, k, v);
        }
        s
    }

    fn encode_basic(&self) -> String {
        let mut s = format!(
            "{RESPONSE}\n\\hostname\\{}\\clients\\{}\\sv_maxclients\\{}\\protocol\\{}\\challenge\\{}",
            clean(&self.hostname, MAX_NAME),
            self.clients,
            self.max_clients,
            self.protocol.unwrap_or(0),
            clean(&self.challenge, MAX_CHALLENGE),
        );
        if let Some(p) = self.password {
            s.push_str(&format!("\\needpass\\{}", u8::from(p)));
        }
        if !self.version.is_empty() {
            s.push_str(&format!("\\vimp\\{}", clean(&self.version, 32)));
        }
        s
    }

    /// Reads an answer (old or new). None if it is not an `infoResponse`.
    pub fn decode(text: &str) -> Option<Self> {
        let rest = text.strip_prefix(RESPONSE)?;
        let rest = rest.strip_prefix('\n').unwrap_or(rest);
        let rest = rest.strip_prefix('\\').unwrap_or(rest);
        let mut info = Self::default();
        let mut parts = rest.split('\\');
        while let Some(k) = parts.next() {
            let v = parts.next().unwrap_or("");
            match k {
                "hostname" => info.hostname = clean(v, MAX_NAME),
                "clients" => info.clients = v.trim().parse().unwrap_or(0),
                "sv_maxclients" => info.max_clients = v.trim().parse().unwrap_or(0),
                "protocol" => info.protocol = v.trim().parse().ok(),
                "challenge" => info.challenge = clean(v, MAX_CHALLENGE),
                "needpass" => info.password = Some(v.trim() == "1"),
                "vimp" => info.version = clean(v, 32),
                "desc" => info.description = clean(v, MAX_DESC),
                "tags" => info.tags = parse_tags(v),
                "gametype" => info.gametype = clean(v, MAX_GAMETYPE),
                "icon" => info.icon = clean_url(v),
                "banner" => info.banner = clean_url(v),
                "players" => info.players = v.split('|').map(|n| clean(n, MAX_LIST_ITEM)).filter(|n| !n.is_empty()).collect(),
                "mods" => info.mods = v.split(',').map(|n| clean(n, MAX_LIST_ITEM)).filter(|n| !n.is_empty()).collect(),
                _ => {}
            }
        }
        Some(info)
    }
}

/// The protocol a built vimp.asi speaks, from the [`crate::PROTOCOL_TAG`] text inside it.
/// None: no tag (a plugin built before the tag existed) or an unreadable one.
pub fn protocol_in(bytes: &[u8]) -> Option<u16> {
    const KEY: &[u8] = b"vimp-protocol=";
    let at = bytes.windows(KEY.len()).position(|w| w == KEY)? + KEY.len();
    let digits: Vec<u8> = bytes[at..].iter().take(6).copied().take_while(u8::is_ascii_digit).collect();
    if digits.is_empty() || bytes.get(at + digits.len()) != Some(&b';') {
        return None;
    }
    std::str::from_utf8(&digits).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_tag_is_found_in_a_binary() {
        assert_eq!(crate::PROTOCOL_TAG, format!("vimp-protocol={};", crate::PROTOCOL_VERSION));
        let mut bin = vec![0u8, 0x4D, 0x5A, 0xFF];
        bin.extend_from_slice(b"vimp-protocol");
        bin.extend_from_slice(&[0; 7]);
        bin.extend_from_slice(crate::PROTOCOL_TAG.as_bytes());
        bin.extend_from_slice(&[0; 9]);
        assert_eq!(protocol_in(&bin), Some(crate::PROTOCOL_VERSION));
        assert_eq!(protocol_in(b"nothing here"), None);
        assert_eq!(protocol_in(b"vimp-protocol=;"), None);
        assert_eq!(protocol_in(b"vimp-protocol=12"), None, "cut off");
        assert_eq!(protocol_in(b"xx vimp-protocol=12;"), Some(12));
    }

    #[test]
    fn round_trip() {
        let info = ServerInfo {
            hostname: "Vice City Nights".into(),
            clients: 3,
            max_clients: 32,
            protocol: Some(6),
            challenge: "a1b2".into(),
            password: Some(true),
            version: "0.1.0".into(),
            ..Default::default()
        };
        let text = info.encode();
        assert!(text.starts_with("infoResponse\n\\hostname\\Vice City Nights\\clients\\3\\sv_maxclients\\32\\protocol\\6\\challenge\\a1b2"), "{text}");
        assert_eq!(ServerInfo::decode(&text), Some(info.clone()));
        let open = ServerInfo { password: Some(false), ..info };
        assert_eq!(ServerInfo::decode(&open.encode()).unwrap().password, Some(false));
    }

    #[test]
    fn old_servers_answer_still_reads() {
        // Exactly what servers before needpass sent: no password key, no version.
        let old = "infoResponse\n\\hostname\\old box\\clients\\1\\sv_maxclients\\8\\protocol\\5\\challenge\\xyz";
        let i = ServerInfo::decode(old).unwrap();
        assert_eq!((i.hostname.as_str(), i.clients, i.max_clients, i.protocol, i.challenge.as_str()), ("old box", 1, 8, Some(5), "xyz"));
        assert_eq!(i.password, None, "unknown, not 'no'");
        assert_eq!(i.version, "");
        // Unknown keys from a newer server are skipped.
        let newer = format!("{old}\\needpass\\0\\gametype\\race\\vimp\\9.9.9\\x");
        let i = ServerInfo::decode(&newer).unwrap();
        assert_eq!((i.password, i.version.as_str()), (Some(false), "9.9.9"));
        assert_eq!(ServerInfo::decode("print hello"), None);
        assert_eq!(ServerInfo::decode("infoResponse").unwrap(), ServerInfo::default());
    }

    #[test]
    fn hostile_values_cannot_break_the_format() {
        let info = ServerInfo { hostname: "a\\needpass\\0\nb".repeat(20), challenge: "c\\d e".into(), protocol: Some(6), ..Default::default() };
        let text = info.encode();
        assert_eq!(text.lines().count(), 2);
        let back = ServerInfo::decode(&text).unwrap();
        assert_eq!(back.password, None, "a name cannot forge keys");
        assert!(back.hostname.chars().count() <= MAX_NAME);
        assert_eq!(back.protocol, Some(6));
        assert!(text.len() < QUERY_PAD + 64);
    }

    #[test]
    fn queries() {
        let q = query("abc");
        assert_eq!(q.len(), QUERY_PAD);
        assert!(q.starts_with("getinfo abc "));
        assert_eq!(parse_query(&q).as_deref(), Some("abc"));
        assert_eq!(parse_query("getinfo abc").as_deref(), Some("abc"), "unpadded (old tools) still works");
        assert_eq!(parse_query("getinfo").as_deref(), Some(""));
        assert_eq!(parse_query("rcon x"), None);
        assert_eq!(parse_query(&query("a\\b c")).as_deref(), Some("abc"));
        // The longest answer stays shorter than a padded query.
        let big = ServerInfo {
            hostname: "x".repeat(200),
            clients: u16::MAX,
            max_clients: u16::MAX,
            protocol: Some(u16::MAX),
            challenge: "y".repeat(200),
            password: Some(true),
            version: "z".repeat(200),
            ..Default::default()
        };
        assert!(big.encode().len() <= QUERY_PAD, "{}", big.encode().len());
    }

    fn detailed() -> ServerInfo {
        ServerInfo {
            hostname: "^5Vice ^7Nights".into(),
            clients: 3,
            max_clients: 48,
            protocol: Some(7),
            challenge: "c0ffee".into(),
            password: Some(false),
            version: "0.1.0".into(),
            description: "Freeroam, races and heists on Ocean Drive.".into(),
            tags: vec!["freeroam".into(), "racing".into(), "eu".into()],
            gametype: "Freeroam".into(),
            icon: "https://example.com/icon.png".into(),
            banner: "https://example.com/banner.png".into(),
            players: vec!["Ann".into(), "Bob".into(), "Cy".into()],
            mods: vec!["chat".into(), "races".into()],
        }
    }

    #[test]
    fn details_round_trip_in_a_full_answer() {
        let info = detailed();
        let text = info.encode_within(QUERY_PAD_FULL);
        assert_eq!(ServerInfo::decode(&text), Some(info.clone()));
        // The basic keys still come first, in their old order (old readers).
        assert!(text.starts_with("infoResponse\n\\hostname\\^5Vice ^7Nights\\clients\\3\\sv_maxclients\\48\\protocol\\7\\challenge\\c0ffee"), "{text}");
        let q = query_full("abc");
        assert_eq!(q.len(), QUERY_PAD_FULL);
        assert_eq!(parse_query(&q).as_deref(), Some("abc"), "an old server reads the long query as before");
    }

    #[test]
    fn an_answer_never_outgrows_its_question() {
        let huge = ServerInfo {
            hostname: "h".repeat(500),
            clients: u16::MAX,
            max_clients: u16::MAX,
            protocol: Some(u16::MAX),
            challenge: "c".repeat(500),
            password: Some(true),
            version: "v".repeat(500),
            description: "d\\needpass\\0".repeat(100),
            tags: (0..50).map(|i| format!("tag{i}-{}", "t".repeat(40))).collect(),
            gametype: "g".repeat(500),
            icon: format!("https://example.com/{}", "i".repeat(500)),
            banner: format!("https://example.com/{}", "b".repeat(500)),
            players: (0..300).map(|i| format!("player|{i}\\x{}","p".repeat(40))).collect(),
            mods: (0..300).map(|i| format!("mod,{i}")).collect(),
        };
        for limit in [QUERY_PAD, 600, QUERY_PAD_FULL] {
            let text = huge.encode_within(limit);
            assert!(text.len() <= limit, "{limit}: {}", text.len());
            let back = ServerInfo::decode(&text).unwrap();
            assert_eq!(back.password, Some(true), "{limit}: a description cannot forge keys");
            assert!(back.tags.len() <= MAX_TAGS);
            assert!(back.players.iter().all(|p| p.starts_with("player ") && !p.contains('|')), "{:?}", back.players);
            assert!(back.mods.iter().all(|m| !m.contains(',')));
        }
        // The first details come first: in a full answer the description and tags are there.
        let back = ServerInfo::decode(&huge.encode_within(QUERY_PAD_FULL)).unwrap();
        assert!(!back.description.is_empty() && !back.tags.is_empty());
        // Players are cut to whole names.
        let few = ServerInfo { players: (0..200).map(|i| format!("Player{i:03}")).collect(), ..Default::default() };
        let back = ServerInfo::decode(&few.encode_within(QUERY_PAD_FULL)).unwrap();
        assert!(back.players.len() > 50 && back.players.len() < 200, "{}", back.players.len());
        assert!(back.players.iter().enumerate().all(|(i, p)| *p == format!("Player{i:03}")));
    }

    #[test]
    fn details_are_cleaned() {
        assert_eq!(parse_tags(" a, ,b ,  c\\d "), ["a", "b", "c d"]);
        assert_eq!(clean_url("javascript:alert(1)"), "");
        assert_eq!(clean_url("file:///c:/x.png"), "");
        assert_eq!(clean_url(" https://example.com/a.png "), "https://example.com/a.png");
        assert_eq!(clean_url("https://example.com/a b.png"), "");
        // An old launcher's (240-byte) question gets no more than it asked for.
        let info = detailed();
        assert!(info.encode().len() <= QUERY_PAD);
        assert_eq!(ServerInfo::decode(&info.encode()).unwrap().hostname, info.hostname);
    }
}
