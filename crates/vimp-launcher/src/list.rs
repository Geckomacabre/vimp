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
    /// The master list's join id (`vimp://join/<id>`), if it is listed there.
    pub join_id: Option<String>,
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
        let mut r = Row { key: e.target.clone(), address, state: Some(state), favourite, lan: e.lan, public: e.public, join_id: e.join_id.clone(), ..Default::default() };
        // Not answered yet: what the master list says (no ping: it is not confirmed).
        let master = match (&shown, &e.status, &e.listed) {
            (None, Status::Asking | Status::NotAsked, Some(l)) => Some(l),
            _ => None,
        };
        if let Some(i) = master {
            r.fill(i);
            if r.name.is_empty() {
                r.name = saved.to_string();
            }
            return r;
        }
        match shown {
            Some((i, ping)) => {
                r.fill(i);
                if i.hostname.is_empty() {
                    r.name = saved.to_string();
                }
                r.ping_ms = Some(ping);
            }
            None => r.name = e.listed.as_ref().map(|l| l.hostname.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| saved.to_string()),
        }
        r
    }

    fn fill(&mut self, i: &ServerInfo) {
        self.name = i.hostname.clone();
        self.clients = i.clients;
        self.max_clients = i.max_clients;
        self.password = i.password;
        self.protocol = i.protocol;
        self.version = i.version.clone();
        self.description = i.description.clone();
        self.tags = i.tags.clone();
        self.gametype = i.gametype.clone();
        self.icon = i.icon.clone();
        self.banner = i.banner.clone();
        self.players = i.players.clone();
        self.mods = i.mods.clone();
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

    /// The row's text as the window draws it; in streamer mode with no address or code in it.
    pub fn shown(&self, streamer: bool) -> Shown {
        let name = if plain(&self.name).trim().is_empty() { self.key.clone() } else { self.name.clone() };
        if !streamer {
            return Shown { title: self.title(), name, address: self.address.clone(), description: self.description.clone() };
        }
        // A join id is looked up publicly to the address: hidden too.
        let secrets: Vec<&str> = std::iter::once(self.key.as_str()).chain(self.address.split_whitespace()).chain(self.join_id.as_deref()).collect();
        let hide = |t: &str| crate::streamer::scrub(t, &secrets);
        Shown { title: hide(&self.title()), name: hide(&name), address: crate::streamer::HIDDEN.into(), description: hide(&self.description) }
    }
}

/// What a row shows (see [`Row::shown`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// The name without colour codes (or the address).
    pub title: String,
    /// The name with its colour codes (or the address).
    pub name: String,
    pub address: String,
    pub description: String,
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
    /// Only servers with every one of these tags (lower case; the Filter menu's Tags).
    pub tags: Vec<String>,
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

    /// Is `tag` one of the tags filtered on?
    pub fn has_tag(&self, tag: &str) -> bool {
        self.tags.iter().any(|t| t.eq_ignore_ascii_case(tag.trim()))
    }

    /// Filters on `tag`, or stops filtering on it.
    pub fn toggle_tag(&mut self, tag: &str) {
        let t = tag.trim().to_lowercase();
        if t.is_empty() {
            return;
        }
        if self.has_tag(&t) {
            self.tags.retain(|x| !x.eq_ignore_ascii_case(&t));
        } else {
            self.tags.push(t);
        }
    }

    /// The tags filtered on, comma separated (for the settings file).
    pub fn tags_text(&self) -> String {
        self.tags.join(",")
    }

    pub fn set_tags(&mut self, s: &str) {
        self.tags.clear();
        for t in s.split(',') {
            if !self.has_tag(t) {
                self.toggle_tag(t);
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
        if !self.tags.iter().all(|t| r.tags.iter().any(|x| x.trim().eq_ignore_ascii_case(t))) {
            return false;
        }
        // `> address`: the search box is a direct connect, not a filter.
        let q = if direct_text(&self.search).is_some() { String::new() } else { self.search.trim().to_lowercase() };
        if q.is_empty() {
            return true;
        }
        // Every word must be found in the name, a tag, the description, the game type or the address.
        let hay = format!("{} {} {} {} {} {}", plain(&r.name), r.tags.join(" "), r.description, r.gametype, r.address, r.key).to_lowercase();
        q.split_whitespace().all(|w| hay.contains(w))
    }
}

/// Every tag of `rows` with how many servers have it, most used first (then by name). Tags are
/// counted in lower case, once per server.
pub fn tag_counts(rows: &[Row]) -> Vec<(String, usize)> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for r in rows {
        let mut seen: Vec<String> = Vec::new();
        for t in &r.tags {
            let t = t.trim().to_lowercase();
            if t.is_empty() || seen.contains(&t) {
                continue;
            }
            match counts.iter_mut().find(|(k, _)| *k == t) {
                Some((_, n)) => *n += 1,
                None => counts.push((t.clone(), 1)),
            }
            seen.push(t);
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    counts
}

/// The search box's direct connect: `> 203.0.113.5:30120` (or `>CODE`) gives what follows the
/// `>`, None for a plain search. Whether it is an address or a code is the browser's to say
/// (`browser::key_of`).
pub fn direct_text(search: &str) -> Option<&str> {
    search.trim_start().strip_prefix('>').map(str::trim)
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
/// names in server.cfg often have.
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
    fn hide_empty_full_and_tags() {
        let mut rows = sample();
        rows[0].tags = vec!["Racing".into()];
        let mut f = Filters { hide_empty: true, hide_full: true, ..Default::default() };
        let mut n = names(&rows, &f);
        n.sort();
        assert_eq!(n, ["locked", "old", "tagged"], "neither empty, silent nor full");
        f = Filters::default();
        f.toggle_tag(" RACING ");
        assert_eq!(f.tags, ["racing"]);
        assert_eq!(names(&rows, &f), ["full", "tagged"], "tags match in any case");
        f.toggle_tag("drift");
        assert_eq!(names(&rows, &f), ["tagged"], "every tag filtered on");
        f.toggle_tag("Racing");
        assert_eq!(f.tags, ["drift"], "a second click stops filtering on it");
        f.set_tags("");
        assert!(f.tags.is_empty());
        assert_eq!(names(&rows, &f).len(), rows.len());
        f.set_tags(" drift, Racing,drift,,");
        assert_eq!(f.tags_text(), "drift,racing");
        // Filters and tags together.
        f.hide_full = true;
        assert_eq!(names(&rows, &f), ["tagged"]);
    }

    #[test]
    fn streamer_mode_shows_no_address_or_code() {
        let mut rows = crate::demo::rows();
        let mut odd = row("203.0.113.77:30120", "", 1, 8, Some(10));
        odd.description = "or join 198.51.100.9:30120".into();
        rows.push(odd);
        let mut coded = row("Q2W3E4", "Code Q2W3E4 inside", 1, 8, Some(10));
        coded.address = "Q2W3E4  203.0.113.90:30120".into();
        rows.push(coded);
        for r in &rows {
            let s = r.shown(true);
            for text in [&s.title, &s.name, &s.address, &s.description] {
                assert!(!text.to_lowercase().contains(&r.key.to_lowercase()), "{:?} shows {}", text, r.key);
                for part in r.address.split_whitespace() {
                    assert!(!text.contains(part), "{text:?} shows {part}");
                }
                assert_eq!(crate::streamer::hide_ips(text), *text, "{text:?} has an address");
            }
            assert_eq!(s.address, "hidden");
            // Off: as it is.
            assert_eq!(r.shown(false).address, r.address);
        }
        assert_eq!(rows[rows.len() - 2].shown(true).title, "hidden", "a server with no name shows as hidden");
        assert_eq!(rows[rows.len() - 2].shown(true).description, "or join hidden");
        assert_eq!(rows[rows.len() - 1].shown(true).title, "Code hidden inside");
        assert_eq!(rows[0].shown(true).title, rows[0].title(), "names stay");
    }

    #[test]
    fn tag_counts_by_server() {
        let mut rows = sample();
        rows[0].tags = vec!["Racing".into(), "racing ".into(), "eu".into()];
        rows[1].tags = vec!["eu".into(), "".into()];
        let c = tag_counts(&rows);
        assert_eq!(c, vec![("eu".to_string(), 2), ("racing".to_string(), 2), ("drift".to_string(), 1)]);
        assert!(tag_counts(&[]).is_empty());
    }

    #[test]
    fn direct_connect_in_the_search_box() {
        assert_eq!(direct_text("> 203.0.113.5:30120"), Some("203.0.113.5:30120"));
        assert_eq!(direct_text("  >K7Q2MZ "), Some("K7Q2MZ"));
        assert_eq!(direct_text(">"), Some(""));
        assert_eq!(direct_text("racing > drift"), None);
        assert_eq!(direct_text("203.0.113.5"), None);
        // What follows is checked by the browser: an address, an IP or a room code.
        let key = |s: &str| direct_text(s).and_then(|t| crate::browser::key_of(t, 30120));
        assert_eq!(key("> 203.0.113.5:30121").as_deref(), Some("203.0.113.5:30121"));
        assert_eq!(key("> 203.0.113.5").as_deref(), Some("203.0.113.5:30120"), "the default port");
        assert_eq!(key(">  ").as_deref(), None);
        assert_eq!(key("> not an address!").as_deref(), None);
        // A `>` search does not filter the list.
        let rows = sample();
        let f = Filters { search: "> 203.0.113.5".into(), ..Default::default() };
        assert_eq!(names(&rows, &f).len(), rows.len());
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
    fn master_rows_show_the_list_until_the_server_answers() {
        let mut e = Entry::new("203.0.113.4:30120", 30120).unwrap();
        e.public = true;
        e.join_id = Some("5ar4hhx".into());
        e.listed = Some(ServerInfo { hostname: "Listed Name".into(), clients: 3, max_clients: 8, protocol: Some(7), tags: vec!["rp".into()], ..Default::default() });
        e.status = Status::Asking;
        let r = Row::of(&e, None, "", false);
        assert_eq!((r.name.as_str(), r.clients, r.ping_ms, r.join_id.as_deref()), ("Listed Name", 3, None, Some("5ar4hhx")));
        assert!(!r.up(), "not confirmed until it answers");
        e.status = Status::Up { info: ServerInfo { hostname: "Own Name".into(), clients: 4, max_clients: 8, ..Default::default() }, ping_ms: 20 };
        let r = Row::of(&e, None, "", false);
        assert_eq!((r.name.as_str(), r.clients, r.ping_ms), ("Own Name", 4, Some(20)));
        e.status = Status::NoAnswer("no answer".into());
        let r = Row::of(&e, None, "", false);
        assert_eq!((r.name.as_str(), r.clients, r.up()), ("Listed Name", 0, false), "silent: its name, no players");
        // Streamer mode hides the join id with the address.
        let mut odd = r.clone();
        odd.description = "join at vimp://join/5ar4hhx".into();
        assert!(!odd.shown(true).description.contains("5ar4hhx"));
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
