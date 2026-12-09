//! `vimp-launcher.ini` beside the launcher: the player's settings, favourite and recent servers.
//! Passwords of servers joined are not saved (the hosted server's own is, as server.cfg's is).

use std::path::Path;

use crate::launch::{Console, HostListing, KEEP_RAM_MAX};
use crate::list::{Filters, SortBy};
use crate::update::Token;

pub const FILE: &str = "vimp-launcher.ini";
pub const MAX_RECENT: usize = 12;

/// A saved server: what to join and the name it had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub target: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub name: String,
    /// The pack folder (with play.ps1); empty: the launcher's own folder.
    pub pack_dir: String,
    /// The game folder; empty: what play.ps1 remembered (game-dir.txt).
    pub game_dir: String,
    pub console: Console,
    pub keep_ram_gb: u8,
    pub run_world: bool,
    /// Rendezvous service for room codes (`host:port`); empty: vimp.ini's.
    pub rendezvous: String,
    /// The UDP port this PC hosts on.
    pub port: u16,
    /// Show the rendezvous service's public server list (off by default).
    pub show_public: bool,
    /// Hosting: put this PC's server on the internet list (off by default).
    pub list_my_server: bool,
    /// The master list (`master_url`; empty: vimp's, `vimp_proto::master::DEFAULT_MASTER`).
    pub master_url: String,
    /// Hosting: the listing key for the master list (`host_license_key`) and the server's
    /// password (`host_password`). Kept, never shown.
    pub license_key: Token,
    pub host_password: Token,
    /// The launcher `vimp://` links were last registered for (registered again when it moves).
    pub url_scheme: String,
    /// Hosting: the server's name, description, tags... in the browser (empty: vimp.ini's).
    pub host: HostListing,
    /// The list shown last (all, public, lan, favourites, recent, home).
    pub tab: String,
    /// The list's filters and sort (the search box is not saved).
    pub filters: Filters,
    pub favourites: Vec<Saved>,
    pub recent: Vec<Saved>,
    /// Streamer mode: no IP address, address code or room code on screen (off by default).
    pub streamer: bool,
    /// `update_token`: overrides the update token built into the launcher. Kept as it is,
    /// never shown.
    pub update_token: Token,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            name: std::env::var("USERNAME").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "player".into()),
            pack_dir: String::new(),
            game_dir: String::new(),
            console: Console::SeriesX,
            keep_ram_gb: 12,
            run_world: false,
            rendezvous: String::new(),
            port: 30120,
            show_public: false,
            list_my_server: false,
            master_url: String::new(),
            license_key: Token::default(),
            host_password: Token::default(),
            url_scheme: String::new(),
            host: HostListing::default(),
            tab: "all".into(),
            filters: Filters::default(),
            favourites: Vec::new(),
            recent: Vec::new(),
            streamer: false,
            update_token: Token::default(),
        }
    }
}

/// `|` separates a saved server's target from its name; neither may hold it or a line break.
fn field(s: &str) -> String {
    s.chars().filter(|c| *c != '|' && !c.is_control()).collect::<String>().trim().to_string()
}

fn saved_line(s: &Saved) -> String {
    format!("{} | {}", field(&s.target), field(&s.name))
}

fn parse_saved(v: &str) -> Option<Saved> {
    let (t, n) = v.split_once('|').unwrap_or((v, ""));
    let target = t.trim().to_string();
    (!target.is_empty()).then(|| Saved { target, name: n.trim().to_string() })
}

impl Settings {
    pub fn parse(text: &str) -> Self {
        let mut s = Self::default();
        for line in text.lines() {
            let line = line.trim_start_matches('\u{feff}').trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') || line.starts_with('[') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let v = v.trim();
            match k.trim().to_ascii_lowercase().as_str() {
                "name" => s.name = v.to_string(),
                "pack_dir" => s.pack_dir = v.to_string(),
                "game_dir" => s.game_dir = v.to_string(),
                "console" => s.console = Console::parse(v),
                "keep_ram_gb" => s.keep_ram_gb = v.parse::<u8>().unwrap_or(s.keep_ram_gb).min(KEEP_RAM_MAX),
                "run_world" => s.run_world = v == "1",
                "rendezvous" => s.rendezvous = v.to_string(),
                "port" => s.port = v.parse().ok().filter(|p| *p != 0).unwrap_or(s.port),
                "show_public" => s.show_public = v == "1",
                "list_my_server" => s.list_my_server = v == "1",
                "master_url" => s.master_url = v.to_string(),
                "host_license_key" => s.license_key = Token::new(v),
                "host_password" => s.host_password = Token::new(v),
                "url_scheme" => s.url_scheme = v.to_string(),
                "host_name" => s.host.name = v.to_string(),
                "host_description" => s.host.description = v.to_string(),
                "host_tags" => s.host.tags = v.to_string(),
                "host_gametype" => s.host.gametype = v.to_string(),
                "host_icon" => s.host.icon = v.to_string(),
                "host_banner" => s.host.banner = v.to_string(),
                "host_max_players" => s.host.max_players = v.parse().unwrap_or(0),
                "tab" => s.tab = v.to_ascii_lowercase(),
                "filters" => s.filters.set_flags(v),
                "sort" => s.filters.sort = SortBy::parse(v),
                "filter_tags" => s.filters.set_tags(v),
                "streamer_mode" => s.streamer = v == "1",
                "favourite" => s.favourites.extend(parse_saved(v)),
                "recent" => s.recent.extend(parse_saved(v)),
                "update_token" => s.update_token = Token::new(v),
                _ => {}
            }
        }
        s.recent.truncate(MAX_RECENT);
        s
    }

    pub fn to_text(&self) -> String {
        let mut t = String::from("; vimp launcher settings (written by the launcher)\n[launcher]\n");
        let one = |k: &str, v: &str| format!("{k} = {}\n", v.replace(['\r', '\n'], ""));
        t += &one("name", &self.name);
        t += &one("pack_dir", &self.pack_dir);
        t += &one("game_dir", &self.game_dir);
        t += &one("console", self.console.arg());
        t += &one("keep_ram_gb", &self.keep_ram_gb.to_string());
        t += &one("run_world", if self.run_world { "1" } else { "0" });
        t += &one("rendezvous", &self.rendezvous);
        t += &one("port", &self.port.to_string());
        t += &one("show_public", if self.show_public { "1" } else { "0" });
        t += &one("list_my_server", if self.list_my_server { "1" } else { "0" });
        t += &one("master_url", &self.master_url);
        if !self.license_key.is_empty() {
            t += &one("host_license_key", self.license_key.expose());
        }
        if !self.host_password.is_empty() {
            t += &one("host_password", self.host_password.expose());
        }
        t += &one("url_scheme", &self.url_scheme);
        t += &one("host_name", &self.host.name);
        t += &one("host_description", &self.host.description);
        t += &one("host_tags", &self.host.tags);
        t += &one("host_gametype", &self.host.gametype);
        t += &one("host_icon", &self.host.icon);
        t += &one("host_banner", &self.host.banner);
        t += &one("host_max_players", &self.host.max_players.to_string());
        t += &one("tab", &self.tab);
        t += &one("filters", &self.filters.flags());
        t += &one("sort", self.filters.sort.key());
        t += &one("filter_tags", &self.filters.tags_text());
        t += &one("streamer_mode", if self.streamer { "1" } else { "0" });
        if !self.update_token.is_empty() {
            t += &one("update_token", self.update_token.expose());
        }
        t += "\n[servers]\n";
        for f in &self.favourites {
            t += &format!("favourite = {}\n", saved_line(f));
        }
        for r in &self.recent {
            t += &format!("recent = {}\n", saved_line(r));
        }
        t
    }

    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path).map(|t| Self::parse(&t)).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let tmp = path.with_extension("ini.tmp");
        std::fs::write(&tmp, self.to_text())?;
        std::fs::rename(&tmp, path)
    }

    pub fn is_favourite(&self, target: &str) -> bool {
        self.favourites.iter().any(|f| f.target.eq_ignore_ascii_case(target))
    }

    /// Adds or removes a favourite; true if it is one now.
    pub fn toggle_favourite(&mut self, target: &str, name: &str) -> bool {
        if self.is_favourite(target) {
            self.favourites.retain(|f| !f.target.eq_ignore_ascii_case(target));
            false
        } else {
            self.favourites.push(Saved { target: field(target), name: field(name) });
            true
        }
    }

    /// A server just joined goes to the top of the recent list.
    pub fn add_recent(&mut self, target: &str, name: &str) {
        let old = self.recent.iter().find(|r| r.target.eq_ignore_ascii_case(target)).map(|r| r.name.clone());
        self.recent.retain(|r| !r.target.eq_ignore_ascii_case(target));
        let name = if name.trim().is_empty() { old.unwrap_or_default() } else { field(name) };
        self.recent.insert(0, Saved { target: field(target), name });
        self.recent.truncate(MAX_RECENT);
    }

    /// Keeps a saved server's name up to date from its answers.
    pub fn rename(&mut self, target: &str, name: &str) -> bool {
        let mut changed = false;
        for s in self.favourites.iter_mut().chain(self.recent.iter_mut()) {
            if s.target.eq_ignore_ascii_case(target) && s.name != field(name) && !name.trim().is_empty() {
                s.name = field(name);
                changed = true;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut s = Settings { name: "Ann".into(), console: Console::SeriesS, keep_ram_gb: 0, run_world: true, port: 30121, rendezvous: "rv.example.net:30199".into(), ..Default::default() };
        s.filters = Filters { hide_empty: true, same_protocol: true, sort: SortBy::Ping, ..Default::default() };
        s.filters.set_tags("drift, eu");
        s.streamer = true;
        s.host = HostListing { name: "^5Ann's ^7server".into(), description: "Drift and chill".into(), tags: "drift, eu".into(), icon: "https://example.com/i.png".into(), max_players: 12, ..Default::default() };
        s.toggle_favourite("10.0.0.2:30120", "Bob's | box\n");
        s.add_recent("ABC123", "");
        s.add_recent("10.0.0.2:30120", "Bob");
        let back = Settings::parse(&s.to_text());
        assert_eq!(back, s);
        assert_eq!(back.favourites[0].name, "Bob's  box");
        assert_eq!(back.recent[0].target, "10.0.0.2:30120");
        // The search box is not saved.
        let mut searched = s.clone();
        searched.filters.search = "drift".into();
        assert_eq!(Settings::parse(&searched.to_text()), s);
        assert!(!Settings::default().streamer, "streamer mode is off by default");
        assert!(!Settings::parse(&Settings::default().to_text()).streamer);
        let mut m = s.clone();
        m.master_url = "https://m.example.dev".into();
        m.license_key = Token::new("vimp_SENTINEL");
        m.host_password = Token::new("pw_SENTINEL");
        m.url_scheme = r"D:\pack\vimp-launcher.exe".into();
        let back = Settings::parse(&m.to_text());
        assert_eq!(back, m);
        assert!(!format!("{back:?}").contains("SENTINEL"), "the listing key is not shown");
    }

    #[test]
    fn update_token_survives_a_save_and_is_not_shown() {
        let s = Settings::parse("[launcher]\nname = Ann\nupdate_token = SENTINEL-token\n");
        assert_eq!(s.update_token.expose(), "SENTINEL-token");
        assert!(!format!("{s:?}").contains("SENTINEL"));
        let back = Settings::parse(&s.to_text());
        assert_eq!(back.update_token.expose(), "SENTINEL-token", "the launcher's own save keeps it");
        assert!(!Settings::default().to_text().contains("update_token"), "no empty key is written");
    }

    #[test]
    fn bad_values_fall_back() {
        let s = Settings::parse("\u{feff}[launcher]\nkeep_ram_gb = 99\nport = 0\nconsole = ps9\nfavourite =   \nrecent = x|\nunknown = 1\n");
        assert_eq!(s.keep_ram_gb, KEEP_RAM_MAX);
        assert_eq!(s.port, 30120);
        assert_eq!(s.console, Console::SeriesX);
        assert!(s.favourites.is_empty());
        assert_eq!(s.recent, vec![Saved { target: "x".into(), name: String::new() }]);
    }

    #[test]
    fn favourites_and_recent() {
        let mut s = Settings::default();
        assert!(s.toggle_favourite("1.2.3.4:5", "A"));
        assert!(s.is_favourite("1.2.3.4:5"));
        assert!(!s.toggle_favourite("1.2.3.4:5", "A"));
        assert!(s.favourites.is_empty());
        for i in 0..20 {
            s.add_recent(&format!("10.0.0.{i}:30120"), "x");
        }
        assert_eq!(s.recent.len(), MAX_RECENT);
        assert_eq!(s.recent[0].target, "10.0.0.19:30120");
        s.add_recent("10.0.0.15:30120", "");
        assert_eq!(s.recent[0], Saved { target: "10.0.0.15:30120".into(), name: "x".into() }, "moved up, name kept");
        assert!(s.rename("10.0.0.15:30120", "New name"));
        assert!(!s.rename("10.0.0.15:30120", "New name"));
        let dir = std::env::temp_dir().join(format!("vimp-launcher-ini-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(FILE);
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p), s);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(Settings::load(&dir.join("missing.ini")).port, 30120);
    }
}
