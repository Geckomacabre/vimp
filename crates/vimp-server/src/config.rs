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
                // vimp's: players hurt each other (and each other's entities); default on.
                "sv_friendlyfire" => self.cfg.friendly_fire = !matches!(arg(1).to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"),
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
                "rcon_password" => self.rcon_password = arg(1),
                "sv_rendezvous" => self.rendezvous = Some(arg(1)).filter(|s| !s.is_empty()),
                "sv_public" => self.public = matches!(arg(1).as_str(), "1" | "true" | "yes" | "on"),
                "exec" => {
                    let p = dir.join(arg(1));
                    if let Err(e) = self.exec(&p, depth + 1) {
                        self.warnings.push(e);
                    }
                }
                "sv_licensekey" | "load_server_icon" | "sv_scripthookallowed" | "sv_enforcegamebuild" | "onesync" => {
                    self.warnings.push(format!("{cmd}: not used by vimp (ignored)"));
                }
                _ => self.lines.push(raw.trim().to_string()),
            }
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
        assert_eq!(b.warnings.len(), 1);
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
}
