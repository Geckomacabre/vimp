//! The server list as the window shows it: one [`Row`] per server with everything known about
//! it, the filters (search, hide full / empty / password, same protocol only) and the sort
//! (players, ping, name). Pure data, so it is tested without a window.

use vimp_proto::status::ServerInfo;

use crate::browser::{Entry, Status, Verdict, verdict};

/// Where a row stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Up,
    Asking,
    NoAnswer(String),
    NotAsked,
}

/// One server as shown.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Row {
    /// What is joined (`ip:port` or a room code); the entry's key.
    pub key: String,
    /// Its name, with `^0`..`^9` colour codes (see [`spans`]).
    pub name: String,
    /// What the address column shows (`CODE  ip:port`, or the key).
    pub address: String,
    pub state: Option<State>,
    pub clients: u16,
    pub max_clients: u16,
    pub ping_ms: Option<u32>,
    /// Needs a password (None: an old server that does not say).
    pub password: Option<bool>,
    pub protocol: Option<u16>,
    pub version: String,
    pub favourite: bool,
    pub lan: bool,
    pub public: bool,
    pub description: String,
    pub tags: Vec<String>,
    pub gametype: String,
    /// Image addresses (PNG over https), empty if none.
    pub icon: String,
    pub banner: String,
    /// Player names, as many as the server's answer had room for.
    pub players: Vec<String>,
    /// The server's resources.
    pub mods: Vec<String>,
}

impl Row {
    /// A row for `e`; `last` is its last answer, shown while it is asked again (no flicker at
    /// every refresh); `saved` is the name it was saved under.
    pub fn of(e: &Entry, last: Option<(&ServerInfo, u32)>, saved: &str, favourite: bool) -> Self {
        let state = match &e.status {
            Status::Up { .. } => State::Up,
            Status::Asking => State::Asking,
            Status::NoAnswer(w) => State::NoAnswer(w.clone()),
            Status::NotAsked => State::NotAsked,
        };
        let shown = match &e.status {
            Status::Up { info, ping_ms } => Some((info, *ping_ms)),
            Status::Asking => last,
            _ => None,
        };
        let address = match (&e.room, e.addr) {
            (Some(code), Some(addr)) => format!("{code}  {addr}"),
            _ => e.target.clone(),
        };
        let mut r = Row { key: e.target.clone(), address, state: Some(state), favourite, lan: e.lan, public: e.public, ..Default::default() };
        match shown {
            Some((i, ping)) => {
                r.name = if i.hostname.is_empty() { saved.to_string() } else { i.hostname.clone() };
                r.clients = i.clients;
                r.max_clients = i.max_clients;
                r.ping_ms = Some(ping);
                r.password = i.password;
                r.protocol = i.protocol;
                r.version = i.version.clone();
                r.description = i.description.clone();
                r.tags = i.tags.clone();
                r.gametype = i.gametype.clone();
                r.icon = i.icon.clone();
                r.banner = i.banner.clone();
                r.players = i.players.clone();
                r.mods = i.mods.clone();
            }
            None => r.name = saved.to_string(),
        }
        r
    }

    pub fn up(&self) -> bool {
        self.state == Some(State::Up) || (self.state == Some(State::Asking) && self.ping_ms.is_some())
    }

    pub fn full(&self) -> bool {
        self.max_clients > 0 && self.clients >= self.max_clients
    }

    pub fn verdict(&self, ours: u16) -> Verdict {
        match self.protocol {
            Some(p) if p != ours => Verdict::Mismatch { server: p, ours },
            Some(_) => Verdict::Ok,
            None => Verdict::Unknown,
        }
    }

    /// The name without colour codes, or the address if it has none.
    pub fn title(&self) -> String {
        let p = plain(&self.name);
        if p.trim().is_empty() { self.key.clone() } else { p }
    }
}

/// What a row's verdict is, from its entry (same rule as [`verdict`]).
pub fn entry_verdict(e: &Entry, ours: u16) -> Verdict {
    verdict(&e.status, ours)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortBy {
    #[default]
    Players,
    Ping,
    Name,
}

impl SortBy {
    pub fn key(self) -> &'static str {
        match self {
            SortBy::Players => "players",
            SortBy::Ping => "ping",
            SortBy::Name => "name",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "ping" => SortBy::Ping,
            "name" => SortBy::Name,
            _ => SortBy::Players,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Filters {
    pub search: String,
    pub hide_full: bool,
    pub hide_empty: bool,
    pub hide_password: bool,
    pub same_protocol: bool,
    pub sort: SortBy,
}

impl Filters {
    /// `hide_full,hide_empty,...` for the settings file.
    pub fn flags(&self) -> String {
        let mut v = Vec::new();
        for (on, k) in [(self.hide_full, "hide_full"), (self.hide_empty, "hide_empty"), (self.hide_password, "hide_password"), (self.same_protocol, "same_protocol")] {
            if on {
                v.push(k);
            }
        }
        v.join(",")
    }

    pub fn set_flags(&mut self, s: &str) {
        for f in s.split(',').map(|f| f.trim().to_ascii_lowercase()) {
            match f.as_str() {
                "hide_full" => self.hide_full = true,
                "hide_empty" => self.hide_empty = true,
                "hide_password" => self.hide_password = true,
                "same_protocol" => self.same_protocol = true,
                _ => {}
            }
        }
    }

    /// Does `r` pass the filters (not the sort)?
    pub fn passes(&self, r: &Row, ours: u16) -> bool {
        if self.hide_full && r.full() {
            return false;
        }
        // Empty: no players, or not answering (nobody can be playing there).
        if self.hide_empty && (r.clients == 0 || !r.up()) {
            return false;
        }
        if self.hide_password && r.password == Some(true) {
            return false;
        }
        if self.same_protocol && matches!(r.verdict(ours), Verdict::Mismatch { .. }) {
            return false;
        }
        let q = self.search.trim().to_lowercase();
        if q.is_empty() {
            return true;
        }
        // Every word must be found in the name, a tag, the description, the game type or the address.
        let hay = format!("{} {} {} {} {} {}", plain(&r.name), r.tags.join(" "), r.description, r.gametype, r.address, r.key).to_lowercase();
        q.split_whitespace().all(|w| hay.contains(w))
    }
}

/// The rows to show, in order: indices into `rows`.
pub fn visible(rows: &[Row], f: &Filters, ours: u16) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..rows.len()).filter(|&i| f.passes(&rows[i], ours)).collect();
    let name = |r: &Row| r.title().to_lowercase();
    idx.sort_by(|&a, &b| {
        let (x, y) = (&rows[a], &rows[b]);
        // Servers that answer come first, whatever the sort.
        let up = y.up().cmp(&x.up());
        let by = match f.sort {
            SortBy::Players => y.clients.cmp(&x.clients).then_with(|| x.ping_ms.unwrap_or(u32::MAX).cmp(&y.ping_ms.unwrap_or(u32::MAX))),
            SortBy::Ping => x.ping_ms.unwrap_or(u32::MAX).cmp(&y.ping_ms.unwrap_or(u32::MAX)),
            SortBy::Name => std::cmp::Ordering::Equal,
        };
        up.then(by).then_with(|| name(x).cmp(&name(y))).then_with(|| x.key.cmp(&y.key))
    });
    idx
}

/// A name's text in coloured pieces: `^0`..`^9` start a colour (None: the default), as server
/// names in FiveM-style cfgs often have.
pub fn spans(name: &str) -> Vec<(String, Option<u8>)> {
    let mut out: Vec<(String, Option<u8>)> = Vec::new();
    let mut colour = None;
    let mut cur = String::new();
    let mut it = name.chars().peekable();
    while let Some(c) = it.next() {
        if c == '^'
            && let Some(d) = it.peek().and_then(|d| d.to_digit(10))
        {
            it.next();
            if !cur.is_empty() {
                out.push((std::mem::take(&mut cur), colour));
            }
            colour = if d == 0 || d == 7 { None } else { Some(d as u8) };
            continue;
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        out.push((cur, colour));
    }
    out
}

/// A name without its colour codes.
pub fn plain(name: &str) -> String {
    spans(name).into_iter().map(|(s, _)| s).collect()
}

/// How many of four bars a ping fills.
pub fn ping_bars(ping_ms: Option<u32>) -> u8 {
    match ping_ms {
        None => 0,
        Some(p) if p < 60 => 4,
        Some(p) if p < 120 => 3,
        Some(p) if p < 220 => 2,
        Some(_) => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(key: &str, name: &str, clients: u16, max: u16, ping: Option<u32>) -> Row {
        Row {
            key: key.into(),
            name: name.into(),
            address: key.into(),
            state: Some(if ping.is_some() { State::Up } else { State::NoAnswer("no answer".into()) }),
            clients,
            max_clients: max,
            ping_ms: ping,
            password: Some(false),
            protocol: Some(7),
            ..Default::default()
        }
    }

    fn names(rows: &[Row], f: &Filters) -> Vec<String> {
        visible(rows, f, 7).into_iter().map(|i| rows[i].key.clone()).collect()
    }

    fn sample() -> Vec<Row> {
        let mut locked = row("locked", "^1Red ^7Locked", 3, 16, Some(40));
        locked.password = Some(true);
        let mut old = row("old", "Old Protocol", 9, 32, Some(30));
        old.protocol = Some(6);
        let mut tagged = row("tagged", "Beach Races", 5, 32, Some(150));
        tagged.tags = vec!["racing".into(), "drift".into()];
        tagged.description = "Ocean Drive every night".into();
        vec![row("full", "Full House", 8, 8, Some(90)), row("empty", "Empty Lot", 0, 32, Some(20)), locked, old, tagged, row("gone", "Gone", 0, 0, None)]
    }

    #[test]
    fn sort_by_players_ping_and_name() {
        let rows = sample();
        let mut f = Filters::default();
        assert_eq!(names(&rows, &f), ["old", "full", "tagged", "locked", "empty", "gone"], "most players first; silent servers last");
        f.sort = SortBy::Ping;
        assert_eq!(names(&rows, &f), ["empty", "old", "locked", "full", "tagged", "gone"]);
        f.sort = SortBy::Name;
        // Colour codes do not count: "Red Locked" sorts under R.
        assert_eq!(names(&rows, &f), ["tagged", "empty", "full", "old", "locked", "gone"]);
    }

    #[test]
    fn filters() {
        let rows = sample();
        let f = |set: fn(&mut Filters)| {
            let mut f = Filters::default();
            set(&mut f);
            let mut n = names(&rows, &f);
            n.sort();
            n
        };
        assert_eq!(f(|f| f.hide_full = true), ["empty", "gone", "locked", "old", "tagged"]);
        assert_eq!(f(|f| f.hide_empty = true), ["full", "locked", "old", "tagged"], "no players or no answer");
        assert_eq!(f(|f| f.hide_password = true), ["empty", "full", "gone", "old", "tagged"]);
        assert_eq!(f(|f| f.same_protocol = true), ["empty", "full", "gone", "locked", "tagged"]);
        // Search: every word, in the name (without colours), tags, description or address.
        assert_eq!(f(|f| f.search = "red locked".into()), ["locked"]);
        assert_eq!(f(|f| f.search = "  DRIFT ".into()), ["tagged"]);
        assert_eq!(f(|f| f.search = "ocean night".into()), ["tagged"]);
        assert_eq!(f(|f| f.search = "^1".into()), Vec::<String>::new());
        assert_eq!(f(|f| f.search = "gone".into()), ["gone"]);
        assert!(f(|f| f.search = "nothing like it".into()).is_empty());
    }

    #[test]
    fn filter_flags_round_trip() {
        let f = Filters { hide_full: true, same_protocol: true, ..Default::default() };
        assert_eq!(f.flags(), "hide_full,same_protocol");
        let mut g = Filters::default();
        g.set_flags(" hide_full , same_protocol,bogus");
        assert_eq!(g, f);
        assert_eq!(SortBy::parse("PING"), SortBy::Ping);
        assert_eq!(SortBy::parse("?"), SortBy::Players);
        assert_eq!(SortBy::parse(SortBy::Name.key()), SortBy::Name);
    }

    #[test]
    fn colour_codes() {
        assert_eq!(spans("^1Red^7 and ^5cyan"), vec![("Red".into(), Some(1)), (" and ".into(), None), ("cyan".into(), Some(5))]);
        assert_eq!(plain("^2[EU]^0 Vice ^^9x^"), "[EU] Vice ^x^");
        assert_eq!(spans("plain"), vec![("plain".into(), None)]);
        assert!(spans("^1").is_empty());
    }

    #[test]
    fn ping_bar_steps() {
        assert_eq!([None, Some(10), Some(80), Some(150), Some(400)].map(ping_bars), [0, 4, 3, 2, 1]);
    }

    #[test]
    fn rows_keep_the_last_answer_while_asked_again() {
        let mut e = Entry::new("203.0.113.4:30120", 30120).unwrap();
        let info = ServerInfo { hostname: "Back Again".into(), clients: 4, max_clients: 10, protocol: Some(7), tags: vec!["rp".into()], ..Default::default() };
        e.status = Status::Asking;
        let r = Row::of(&e, Some((&info, 33)), "saved name", true);
        assert_eq!((r.name.as_str(), r.clients, r.ping_ms, r.tags.len()), ("Back Again", 4, Some(33), 1));
        assert!(r.up() && r.favourite);
        let r = Row::of(&e, None, "saved name", false);
        assert_eq!((r.name.as_str(), r.ping_ms), ("saved name", None));
        assert!(!r.up());
        e.status = Status::NoAnswer("no answer".into());
        let r = Row::of(&e, Some((&info, 33)), "", false);
        assert!(!r.up() && r.clients == 0, "a server that stopped answering shows as such");
        assert_eq!(r.title(), "203.0.113.4:30120");
    }
}
