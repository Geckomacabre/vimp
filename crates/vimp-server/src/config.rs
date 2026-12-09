//! `server.cfg`: FiveM's console-command config file.
//!
//! A first pass (before the socket opens) applies what has to be known up front
//! (`endpoint_add_udp`, `sv_hostname`, `sv_maxclients`, `sv_password`, `rcon_password`) and
//! follows `exec`; every other line (`ensure`, `set`, `add_ace`...) is kept, in order, to run on
//! the server console once the resources are loaded.

use std::path::{Path, PathBuf};

use crate::server::ServerConfig;

/// Splits a console line into words: `"quoted words"`, `#` and `//` comments, `;` separators
/// are not special (FiveM's cfg has none in practice).
pub fn split(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut has = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                quoted = false;
            } else if c == '\\' && chars.peek() == Some(&'"') {
                cur.push('"');
                chars.next();
            } else {
                cur.push(c);
            }
            continue;
        }
        match c {
            '"' => {
                quoted = true;
                has = true;
            }
            '#' => break,
            '/' if chars.peek() == Some(&'/') => break,
            c if c.is_whitespace() => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            c => {
                cur.push(c);
                has = true;
            }
        }
    }
    if has {
        out.push(cur);
    }
    out
}

/// Quotes a word for a console line if it needs it.
pub fn quote(w: &str) -> String {
    if w.is_empty() || w.contains(char::is_whitespace) || w.contains(['"', '#']) {
        format!("\"{}\"", w.replace('"', "\\\""))
    } else {
        w.to_string()
    }
}

#[derive(Debug, Clone, Default)]
pub struct Boot {
    pub cfg: ServerConfig,
    pub rcon_password: String,
    /// The folder the cfg file is in (resources are found under `<base>/resources`).
    pub base: PathBuf,
    /// Lines for the console, in order.
    pub lines: Vec<String>,
    /// `sv_rendezvous host:port`: register with a rendezvous service for a room code.
    pub rendezvous: Option<String>,
    /// `sv_public 1`: list this server on the rendezvous service's public list (opt-in).
    pub public: bool,
    /// The master list: `sv_master`, `sv_licenseKey`, `sv_listed` (see `master`).
    pub master: crate::master::MasterListing,
    pub warnings: Vec<String>,
}

impl Boot {
    pub fn load(path: &Path) -> Result<Self, String> {
        let mut b = Boot { base: path.parent().map(Path::to_path_buf).unwrap_or_default(), ..Default::default() };
        b.exec(path, 0)?;
        Ok(b)
    }

    /// From text (tests; `exec` is then relative to `base`).
    pub fn from_text(text: &str, base: &Path) -> Self {
        let mut b = Boot { base: base.to_path_buf(), ..Default::default() };
        b.lines_of(text, base, 0);
        b
    }

    fn exec(&mut self, path: &Path, depth: u32) -> Result<(), String> {
        if depth > 8 {
            return Err(format!("{}: exec nested too deep", path.display()));
        }
        let text = std::fs::read_to_string(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        self.lines_of(&text, &dir, depth);
        Ok(())
    }

    fn lines_of(&mut self, text: &str, dir: &Path, depth: u32) {
        for raw in text.lines() {
            let w = split(raw);
            let Some(cmd) = w.first() else { continue };
            let arg = |i: usize| w.get(i).cloned().unwrap_or_default();
            match cmd.to_ascii_lowercase().as_str() {
                "endpoint_add_udp" => match arg(1).parse() {
                    Ok(a) => self.cfg.endpoint = a,
                    Err(_) => self.warnings.push(format!("endpoint_add_udp: bad address {:?}", arg(1))),
                },
                "endpoint_add_tcp" => {}
                "sv_hostname" => {
                    self.cfg.hostname = arg(1);
                    self.lines.push(raw.trim().to_string());
                }
                "sv_maxclients" => match arg(1).parse::<u16>() {
                    Ok(n) if (1..=1024).contains(&n) => self.cfg.max_clients = n,
                    _ => self.warnings.push(format!("sv_maxclients: bad number {:?}", arg(1))),
                },
                "sv_password" => self.cfg.password = arg(1),
                // vimp's: write every player's state to this file (vimp-ghost --replay plays it back).
                "sv_record" => self.cfg.record = Some(arg(1)).filter(|p| !p.trim().is_empty()).map(std::path::PathBuf::from),
                // vimp's: players hurt each other (and each other's entities); default on.
                "sv_friendlyfire" => self.cfg.friendly_fire = !matches!(arg(1).to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"),
                // vimp's: a chat line when a player dies, with who killed them; default on.
                "sv_deathmessages" => self.cfg.death_messages = !matches!(arg(1).to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"),
                // vimp's: players near each other share one game's ambient peds and traffic.
                "sv_population" => self.cfg.population = !matches!(arg(1).to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"),
                "sv_populationrange" => match arg(1).parse::<f32>() {
                    Ok(r) if (20.0..=2000.0).contains(&r) => self.cfg.population_range = r,
                    _ => self.warnings.push(format!("sv_populationRange: bad number {:?}", arg(1))),
                },
                // vimp's time and weather sync: who decides (a player's game, the server, nobody),
                // what to start with, how fast the server's own clock runs, how long changes take.
                "sv_worldsync" => match crate::worldsync::WorldMode::parse(&arg(1)) {
                    Some(m) => self.cfg.world_mode = m,
                    None => self.warnings.push(format!("sv_worldSync: host, server or off, not {:?}", arg(1))),
                },
                "sv_weather" => match vimp_proto::weather::parse(&arg(1)) {
                    0 => self.warnings.push(format!("sv_weather: bad weather {:?}", arg(1))),
                    h => self.cfg.world_weather = h,
                },
                "sv_time" => {
                    let (h, m) = match arg(1).split_once(':') {
                        Some((h, m)) => (h.parse::<u8>().ok(), m.parse::<u8>().ok()),
                        None => (arg(1).parse::<u8>().ok(), if arg(2).is_empty() { Some(0) } else { arg(2).parse::<u8>().ok() }),
                    };
                    match (h, m) {
                        (Some(h), Some(m)) if h < 24 && m < 60 => self.cfg.world_time = Some((h, m)),
                        _ => self.warnings.push(format!("sv_time: <hours> [minutes], not {:?}", w[1..].join(" "))),
                    }
                }
                "sv_freezetime" => self.cfg.world_freeze = !matches!(arg(1).to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"),
                "sv_clockmsperminute" => match arg(1).parse::<u32>() {
                    Ok(n) if (100..=600_000).contains(&n) => self.cfg.clock_ms_per_minute = n,
                    _ => self.warnings.push(format!("sv_clockMsPerMinute: bad number {:?}", arg(1))),
                },
                "sv_weathertransition" => match arg(1).parse::<f32>() {
                    Ok(t) if (0.0..=600.0).contains(&t) => self.cfg.weather_transition = t,
                    _ => self.warnings.push(format!("sv_weatherTransition: bad number {:?}", arg(1))),
                },
                // The server browser's details (see vimp_proto::status): the usual cfg names, and
                // vimp's own short ones.
                "sv_projectdesc" | "sv_description" => self.cfg.description = w[1..].join(" "),
                "sv_tags" => self.cfg.tags = vimp_proto::status::parse_tags(&w[1..].join(" ")),
                "sv_gametype" => self.cfg.gametype = arg(1),
                "sv_icon" => self.url(&arg(1), "sv_icon", |c, u| c.icon = u),
                "sv_banner" => self.url(&arg(1), "sv_banner", |c, u| c.banner = u),
                "set" | "sets" | "setr" => {
                    // The convar is set too (scripts may read it): the line is kept.
                    match arg(1).to_ascii_lowercase().as_str() {
                        "tags" => self.cfg.tags = vimp_proto::status::parse_tags(&arg(2)),
                        "gametype" => self.cfg.gametype = arg(2),
                        "locale" => self.cfg.locale = vimp_proto::master::clean_locale(&arg(2)),
                        "sv_projectdesc" => self.cfg.description = arg(2),
                        "banner_detail" => self.url(&arg(2), "banner_detail", |c, u| c.banner = u),
                        _ => {}
                    }
                    self.lines.push(raw.trim().to_string());
                }
                "rcon_password" => self.rcon_password = arg(1),
                "sv_rendezvous" => self.rendezvous = Some(arg(1)).filter(|s| !s.is_empty()),
                "sv_public" => self.public = matches!(arg(1).as_str(), "1" | "true" | "yes" | "on"),
                // The master list (FiveM's names): where, the listing key, and whether to list.
                "sv_master" | "sv_master1" => self.master.master = arg(1),
                "sv_licensekey" => self.master.key = crate::master::LicenseKey::new(&arg(1)),
                "sv_listed" => self.master.listed = Some(!matches!(arg(1).to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no")),
                "sv_locale" => self.cfg.locale = vimp_proto::master::clean_locale(&arg(1)),
                "exec" => {
                    let p = dir.join(arg(1));
                    if let Err(e) = self.exec(&p, depth + 1) {
                        self.warnings.push(e);
                    }
                }
                "load_server_icon" => self.warnings.push("load_server_icon: not used by vimp (ignored; sv_icon takes an https address of a PNG)".into()),
                "sv_scripthookallowed" | "sv_enforcegamebuild" | "onesync" => {
                    self.warnings.push(format!("{cmd}: not used by vimp (ignored)"));
                }
                _ => self.lines.push(raw.trim().to_string()),
            }
        }
    }
}

impl Boot {
    /// An image address for the browser: http(s) only.
    fn url(&mut self, v: &str, key: &str, set: impl FnOnce(&mut ServerConfig, String)) {
        let u = vimp_proto::status::clean_url(v);
        if u.is_empty() && !v.trim().is_empty() {
            let hint = if v.trim_end().ends_with(':') { " (quote the address: // starts a comment)" } else { "" };
            self.warnings.push(format!("{key}: not an http(s) address: {v:?}{hint}"));
        }
        set(&mut self.cfg, u);
    }
}

/// What a host sets about its server for the browser, over server.cfg (vimp.ini's `server_*`
/// keys for a game's listen server, filled by the launcher's Settings). Empty / None: server.cfg's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    pub name: String,
    pub description: String,
    pub tags: String,
    pub gametype: String,
    pub icon: String,
    pub banner: String,
    pub max_players: Option<u16>,
}

impl Listing {
    pub fn apply(&self, b: &mut Boot) {
        let name = self.name.trim();
        if !name.is_empty() {
            b.cfg.hostname = name.to_string();
            // server.cfg's own sv_hostname line would rename it back when it runs.
            b.lines.retain(|l| !split(l).first().is_some_and(|c| c.eq_ignore_ascii_case("sv_hostname")));
        }
        if !self.description.trim().is_empty() {
            b.cfg.description = self.description.trim().to_string();
        }
        if !self.tags.trim().is_empty() {
            b.cfg.tags = vimp_proto::status::parse_tags(&self.tags);
        }
        if !self.gametype.trim().is_empty() {
            b.cfg.gametype = self.gametype.trim().to_string();
        }
        if !self.icon.trim().is_empty() {
            b.url(&self.icon, "server_icon", |c, u| c.icon = u);
        }
        if !self.banner.trim().is_empty() {
            b.url(&self.banner, "server_banner", |c, u| c.banner = u);
        }
        match self.max_players {
            Some(n) if (1..=1024).contains(&n) => b.cfg.max_clients = n,
            Some(n) if n != 0 => b.warnings.push(format!("server_max_players: 1 to 1024, not {n}")),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_comments() {
        assert_eq!(split(r#"sets tags "a b, c"  # note"#), ["sets", "tags", "a b, c"]);
        assert_eq!(split("ensure chat // comment"), ["ensure", "chat"]);
        assert_eq!(split(r#"say "he said \"hi\"""#), ["say", "he said \"hi\""]);
        assert_eq!(split(r#"set empty """#), ["set", "empty", ""]);
        assert!(split("   # only a comment").is_empty());
        assert_eq!(quote("a b"), "\"a b\"");
        assert_eq!(split(&format!("x {}", quote("a \"b\""))), ["x", "a \"b\""]);
    }

    #[test]
    fn boot_pass() {
        let b = Boot::from_text(
            "endpoint_add_tcp \"0.0.0.0:30121\"\nendpoint_add_udp \"0.0.0.0:30121\"\nsv_maxclients 8\nsv_hostname \"My Server\"\nrcon_password pw\nensure chat\nset foo bar\nsv_licenseKey xyz\n",
            Path::new("."),
        );
        assert_eq!(b.cfg.endpoint.port(), 30121);
        assert_eq!(b.cfg.max_clients, 8);
        assert_eq!(b.cfg.hostname, "My Server");
        assert_eq!(b.rcon_password, "pw");
        assert_eq!(b.lines, ["sv_hostname \"My Server\"", "ensure chat", "set foo bar"]);
        assert!(b.warnings.is_empty(), "sv_licenseKey is vimp's too now: {:?}", b.warnings);
        assert_eq!(b.master.key.expose(), "xyz");
        assert!(!b.public, "off unless asked");
        assert!(Boot::from_text("sv_rendezvous rv.example.net:30199
sv_public 1
", Path::new(".")).public);
    }

    #[test]
    fn world_sync_keys() {
        use crate::worldsync::WorldMode;
        let b = Boot::from_text("sv_worldSync server
sv_weather RAIN
sv_time 21:30
sv_freezeTime 1
sv_clockMsPerMinute 4000
sv_weatherTransition 30
", Path::new("."));
        assert_eq!(b.cfg.world_mode, WorldMode::Server);
        assert_eq!(b.cfg.world_weather, 0x54A6_9840);
        assert_eq!(b.cfg.world_time, Some((21, 30)));
        assert!(b.cfg.world_freeze);
        assert_eq!((b.cfg.clock_ms_per_minute, b.cfg.weather_transition), (4000, 30.0));
        assert!(b.warnings.is_empty() && b.lines.is_empty());
        let d = Boot::from_text("sv_time 6
sv_worldSync sometimes
", Path::new("."));
        assert_eq!(d.cfg.world_time, Some((6, 0)));
        assert_eq!(d.cfg.world_mode, WorldMode::Host, "the default stays");
        assert_eq!(d.warnings.len(), 1);
    }

    #[test]
    fn browser_details() {
        let b = Boot::from_text(
            "sv_hostname \"^5Vice ^7Nights\"\nsv_maxclients 48\nsv_projectDesc \"Races every hour\"\nsets tags \"racing, eu\"\nsets gametype Racing\nsv_icon \"https://example.com/i.png\"\nsets banner_detail \"https://example.com/b.png\"\nload_server_icon logo.png\n",
            Path::new("."),
        );
        assert_eq!((b.cfg.hostname.as_str(), b.cfg.max_clients), ("^5Vice ^7Nights", 48));
        assert_eq!(b.cfg.description, "Races every hour");
        assert_eq!(b.cfg.tags, ["racing", "eu"]);
        assert_eq!(b.cfg.gametype, "Racing");
        assert_eq!((b.cfg.icon.as_str(), b.cfg.banner.as_str()), ("https://example.com/i.png", "https://example.com/b.png"));
        // The sets lines still run (convars for scripts); load_server_icon is explained.
        assert!(b.lines.iter().any(|l| l.starts_with("sets tags")));
        assert_eq!(b.warnings.len(), 1, "{:?}", b.warnings);
        assert!(b.warnings[0].contains("sv_icon"));
        let v = Boot::from_text("sv_description plain words here\nsv_tags a,b\nsv_gametype Coop\nsv_banner file:///x.png\n", Path::new("."));
        assert_eq!((v.cfg.description.as_str(), v.cfg.gametype.as_str()), ("plain words here", "Coop"));
        assert_eq!(v.cfg.tags, ["a", "b"]);
        assert_eq!(v.cfg.banner, "");
        assert_eq!(v.warnings.len(), 1, "not an http(s) address");
        // Unquoted, // starts a comment: the warning says so.
        let u = Boot::from_text("sv_icon https://example.com/i.png\n", Path::new("."));
        assert_eq!(u.cfg.icon, "");
        assert!(u.warnings[0].contains("quote"), "{:?}", u.warnings);
    }

    #[test]
    fn a_listing_overrides_the_cfg() {
        let mut b = Boot::from_text("sv_hostname \"From cfg\"\nsv_maxclients 8\nsets tags cfg\nensure chat\n", Path::new("."));
        Listing::default().apply(&mut b);
        assert_eq!((b.cfg.hostname.as_str(), b.cfg.max_clients, b.cfg.tags.len()), ("From cfg", 8, 1), "empty: the cfg's");
        let l = Listing { name: " Ann's server ".into(), description: "Come drive".into(), tags: "drift, chill".into(), icon: "https://example.com/i.png".into(), max_players: Some(16), ..Default::default() };
        l.apply(&mut b);
        assert_eq!((b.cfg.hostname.as_str(), b.cfg.max_clients, b.cfg.description.as_str()), ("Ann's server", 16, "Come drive"));
        assert_eq!(b.cfg.tags, ["drift", "chill"]);
        assert_eq!(b.cfg.icon, "https://example.com/i.png");
        assert!(!b.lines.iter().any(|l| l.starts_with("sv_hostname")), "the cfg's name line would rename it back");
        assert!(b.lines.iter().any(|l| l == "ensure chat"));
        Listing { max_players: Some(5000), ..Default::default() }.apply(&mut b);
        assert_eq!(b.cfg.max_clients, 16);
        assert_eq!(b.warnings.len(), 1);
    }
}
