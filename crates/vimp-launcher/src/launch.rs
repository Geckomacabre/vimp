//! Starting the game: the pack's `play.ps1` with the launcher's settings as its parameters, and
//! vimp's settings as `VIMP_<KEY>` environment variables (they override vimp.ini).
//!
//! Online play starts here only (as on FiveM): Connect and Host write a one-time session file
//! (`vimp_proto::session`: what to join, or the server to host with its settings, a random token
//! and an expiry) and pass `VIMP_SESSION` / `VIMP_SESSION_FILE`; the game reads it once and
//! deletes it. Story mode passes none, and the game stays offline.
//!
//! play.ps1 is used as it is in the packs:
//! - `-Join` and `-HostGame` are never passed: the session does that (play.ps1 passes `VIMP_*`
//!   through; it only clears `LARP_*`).
//! - `-Name` is passed: play.ps1 sets `VIMP_NAME` from it.
//! - `-GameDir` is passed, so the script never asks with `Read-Host` (there is no console).
//! - It does not end with `exit $code`: larp's exit code and the log path are read from what it
//!   prints (`larp (...), name ..., log <path>` and `larp exited with <code>`).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;

use vimp_proto::joincode::{JoinTarget, parse_join};
use vimp_proto::session::{self, HostSession, Session, SessionMode};

use crate::update::Token;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Console {
    #[default]
    SeriesX,
    SeriesS,
}

impl Console {
    pub fn arg(self) -> &'static str {
        match self {
            Self::SeriesX => "series-x",
            Self::SeriesS => "series-s",
        }
    }
    pub fn parse(s: &str) -> Self {
        if s.trim().eq_ignore_ascii_case("series-s") { Self::SeriesS } else { Self::SeriesX }
    }
}

/// play.ps1's `-KeepRamGB` range.
pub const KEEP_RAM_MAX: u8 = 28;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// Join `target` (`ip:port`, an IP, an address code or a room code).
    Join { target: String, password: String },
    /// Host: the game's listen server, with the spec's listing.
    Host,
    /// Story mode: the game with vimp loaded and no session (it stays offline).
    Story,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSpec {
    pub pack_dir: PathBuf,
    pub game_dir: PathBuf,
    pub name: String,
    pub console: Console,
    pub keep_ram_gb: u8,
    pub run_world: bool,
    /// The rendezvous service for room codes (`host:port`; empty: none).
    pub rendezvous: String,
    /// The UDP port this game hosts on, and the default port for a bare IP.
    pub port: u16,
    /// Hosting: on the internet list (the master list with `license_key`, the rendezvous list
    /// with a service).
    pub public: bool,
    /// Hosting: what the browser shows about the server.
    pub listing: HostListing,
    /// Hosting: the master list's listing key, another master (empty: vimp's) and the server's
    /// password (empty: none).
    pub license_key: Token,
    pub master: String,
    pub host_password: Token,
    pub mode: Mode,
}

/// What a host sets about its server for the browser; empty / 0: the pack's vimp.ini's, else
/// the listen server's server.cfg's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostListing {
    pub name: String,
    pub description: String,
    /// Comma separated.
    pub tags: String,
    pub gametype: String,
    /// https addresses of PNG images.
    pub icon: String,
    pub banner: String,
    pub max_players: u16,
}

/// A player name as the server will take it: no control characters, 1..=32 characters; also
/// no quotes and no leading `-` (it is a PowerShell argument).
pub fn clean_name(name: &str) -> String {
    let n: String = name.chars().filter(|c| !c.is_control() && *c != '"').take(32).collect();
    let n = n.trim().trim_start_matches('-').trim();
    if n.is_empty() { "player".into() } else { n.to_string() }
}

/// What a join session names for what the user typed: an address as `ip:port`, a room code as itself
/// (it needs a rendezvous service).
pub fn join_value(text: &str, default_port: u16, rendezvous: &str) -> Result<String, String> {
    match parse_join(text, default_port) {
        Some(JoinTarget::Addr(a)) => Ok(a.to_string()),
        Some(JoinTarget::Room(code)) if rendezvous.trim().is_empty() => {
            Err(format!("{code} is a room code: room codes need a rendezvous service (Settings)"))
        }
        Some(JoinTarget::Room(code)) => Ok(code),
        None if text.trim().is_empty() => Err("type an address or a code".into()),
        None => Err(format!("not an address or code: {}", text.trim())),
    }
}

impl LaunchSpec {
    /// The `VIMP_*` variables the game gets besides the session's. Every other inherited `VIMP_*`
    /// is removed, so only these and vimp.ini count.
    pub fn env(&self) -> Result<Vec<(String, String)>, String> {
        let mut e = vec![("VIMP_NAME".to_string(), clean_name(&self.name)), ("VIMP_PORT".to_string(), self.port.to_string())];
        if !self.rendezvous.trim().is_empty() {
            e.push(("VIMP_RENDEZVOUS".into(), self.rendezvous.trim().to_string()));
        }
        Ok(e)
    }

    /// The session the game gets (None: story mode); `now_s` 0: the clock.
    pub fn session(&self, now_s: u64) -> Result<Option<Session>, String> {
        let mode = match &self.mode {
            Mode::Story => return Ok(None),
            Mode::Join { target, password } => SessionMode::Join { target: join_value(target, self.port, &self.rendezvous)?, password: password.clone() },
            Mode::Host => {
                let l = &self.listing;
                SessionMode::Host(HostSession {
                    port: self.port,
                    name: l.name.clone(),
                    description: l.description.clone(),
                    tags: l.tags.clone(),
                    gametype: l.gametype.clone(),
                    icon: l.icon.clone(),
                    banner: l.banner.clone(),
                    max_players: l.max_players,
                    listed: self.public,
                    license_key: self.license_key.expose().to_string(),
                    master: self.master.trim().to_string(),
                    password: self.host_password.expose().to_string(),
                })
            }
        };
        let now = if now_s == 0 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) } else { now_s };
        Ok(Some(Session::new(mode, now)))
    }

    pub fn play_ps1(&self) -> PathBuf {
        self.pack_dir.join(crate::pack::PLAY_PS1)
    }

    /// powershell.exe's arguments.
    pub fn args(&self) -> Vec<String> {
        let game = self.game_dir.to_string_lossy();
        // A trailing backslash would escape the closing quote of the argument.
        let game = game.trim_end_matches(['\\', '/']);
        let mut a: Vec<String> = ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"].iter().map(|s| s.to_string()).collect();
        a.push(self.play_ps1().to_string_lossy().into_owned());
        a.extend(["-GameDir".into(), game.to_string()]);
        a.extend(["-Name".into(), clean_name(&self.name)]);
        a.extend(["-Console".into(), self.console.arg().into()]);
        a.extend(["-KeepRamGB".into(), self.keep_ram_gb.min(KEEP_RAM_MAX).to_string()]);
        if self.run_world {
            a.push("-RunWorld".into());
        }
        a
    }

    /// The command, ready to spawn (no console window, stdin closed, output piped); a session's
    /// file is written to `session_dir()`.
    pub fn command(&self) -> Result<Command, String> {
        let mut env = self.env()?;
        if let Some(s) = self.session(0)? {
            let file = write_session(&session_dir(), &s)?;
            env.push((session::ENV_TOKEN.into(), s.token.clone()));
            env.push((session::ENV_FILE.into(), file.display().to_string()));
        }
        let mut c = Command::new(powershell());
        c.args(self.args()).current_dir(&self.pack_dir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().to_ascii_uppercase().starts_with("VIMP_") {
                c.env_remove(&k);
            }
        }
        c.envs(env);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            c.creation_flags(CREATE_NO_WINDOW);
        }
        Ok(c)
    }
}

/// Game logs kept in the pack's `home\\logs`: the newest this many of each kind (after ReVIved-MP's
/// "logs of the last ten sessions are kept", 0.0.74).
pub const KEEP_LOGS: usize = 10;

/// Deletes all but the newest `keep` of each kind of game log in `dir`: `play-*.log` (and a
/// `.err` beside one) and `ghost-*.log`. Nothing else in the folder is touched (bug-report
/// captures, traces, other files). Returns what was deleted.
pub fn prune_logs(dir: &Path, keep: usize) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut kinds: [Vec<(std::time::SystemTime, PathBuf)>; 2] = [Vec::new(), Vec::new()];
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_ascii_lowercase();
        let kind = if name.starts_with("play-") && name.ends_with(".log") {
            0
        } else if name.starts_with("ghost-") && name.ends_with(".log") {
            1
        } else {
            continue;
        };
        let Ok(m) = e.metadata() else { continue };
        if m.is_file() {
            kinds[kind].push((m.modified().unwrap_or(std::time::UNIX_EPOCH), e.path()));
        }
    }
    let mut gone = Vec::new();
    for mut v in kinds {
        v.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        for (_, p) in v.into_iter().skip(keep) {
            if std::fs::remove_file(&p).is_ok() {
                let err = p.with_extension("log.err");
                if err.is_file() {
                    let _ = std::fs::remove_file(&err);
                }
                gone.push(p);
            }
        }
    }
    gone
}

/// The pack's script for two games on this PC (one hosting, one joining it; see the script).
pub const TWO_GAMES_PS1: &str = "tools\\two-games.ps1";

/// powershell.exe's arguments for two games on this PC: `name` plays game 1 (mouse and keyboard)
/// and `name-2` game 2 (controller 1). The script finds larp, the saves and the ports itself.
pub fn two_games_args(pack: &Path, game_dir: &Path, name: &str) -> Vec<String> {
    let game = game_dir.to_string_lossy();
    let game = game.trim_end_matches(['\\', '/']);
    let pack_s = pack.to_string_lossy();
    let pack_s = pack_s.trim_end_matches(['\\', '/']);
    let n = clean_name(name);
    let second: String = format!("{}-2", n.chars().take(30).collect::<String>());
    let mut a: Vec<String> = ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"].iter().map(|s| s.to_string()).collect();
    a.push(pack.join(TWO_GAMES_PS1).to_string_lossy().into_owned());
    a.extend(["-Pack".into(), pack_s.to_string(), "-GameDir".into(), game.to_string(), "-Names".into(), format!("{n},{second}")]);
    a
}

/// Starts [`two_games_args`] (no console window; it ends once both games are started).
pub fn start_two_games(pack: &Path, game_dir: &Path, name: &str) -> Result<(), String> {
    let script = pack.join(TWO_GAMES_PS1);
    if !script.is_file() {
        return Err(format!("no {TWO_GAMES_PS1} in the pack: copy it from vimp's tools folder"));
    }
    let mut c = Command::new(powershell());
    c.args(two_games_args(pack, game_dir, name)).current_dir(pack).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().to_ascii_uppercase().starts_with("VIMP_") {
            c.env_remove(&k);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    c.spawn().map(|_| ()).map_err(|e| format!("could not start {TWO_GAMES_PS1}: {e}"))
}

/// Where session files go: the user's temp folder (never the pack, so a release never holds one).
pub fn session_dir() -> PathBuf {
    std::env::temp_dir().join("vimp-sessions")
}

/// Writes a session file (old ones left by games that never started are removed first).
pub fn write_session(dir: &Path, s: &Session) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot write the session: {e}"))?;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for f in rd.flatten() {
            let old = f.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a.as_secs() > session::TTL_S);
            if old && f.file_name().to_string_lossy().starts_with("vimp-session-") {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }
    let file = dir.join(format!("vimp-session-{}.txt", &s.token[..s.token.len().min(12)]));
    std::fs::write(&file, s.encode()).map_err(|e| format!("cannot write the session: {e}"))?;
    Ok(file)
}

pub fn powershell() -> PathBuf {
    if let Some(root) = std::env::var_os("SystemRoot") {
        let p = Path::new(&root).join("System32").join("WindowsPowerShell").join("v1.0").join("powershell.exe");
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from("powershell.exe")
}

/// What a line of play.ps1's output says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    Log(PathBuf),
    Exited(i32),
}

pub fn parse_line(line: &str) -> Option<Said> {
    let l = line.trim();
    if let Some(code) = l.strip_prefix("larp exited with ") {
        return code.trim().parse().ok().map(Said::Exited);
    }
    if l.starts_with("larp (")
        && let Some(i) = l.rfind(", log ")
    {
        return Some(Said::Log(PathBuf::from(l[i + 6..].trim())));
    }
    None
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Outcome {
    /// larp's exit code, if play.ps1 got as far as starting it.
    pub larp: Option<i32>,
    /// powershell's own exit code (1 when play.ps1 threw: no game folder, larp already running).
    pub script: Option<i32>,
    pub log: Option<PathBuf>,
    /// The first line play.ps1 wrote to stderr (a thrown error's message).
    pub error: Option<String>,
    /// The last lines play.ps1 printed (its error, or the end of larp's log).
    pub tail: Vec<String>,
}

impl Outcome {
    pub fn ok(&self) -> bool {
        self.larp == Some(0)
    }

    /// One line for the user.
    pub fn summary(&self) -> String {
        let log = self.log.as_ref().map(|p| format!(" Log: {}", p.display())).unwrap_or_default();
        match (self.larp, self.script) {
            (Some(0), _) => "The game closed normally.".into(),
            (Some(c), _) => format!("The game exited with code {c} (0x{:08X}).{log}", c as u32),
            (None, Some(s)) => {
                let why = self.error.clone().or_else(|| self.tail.iter().rev().find(|l| !l.trim().is_empty()).cloned()).unwrap_or_default();
                format!("play.ps1 stopped before the game started (exit {s}): {why}{log}")
            }
            (None, None) => format!("The game's start script ended without a status.{log}"),
        }
    }
}

/// A started game: play.ps1's output is read on two threads.
pub struct Running {
    child: Child,
    lines: mpsc::Receiver<(bool, String)>,
    pub outcome: Outcome,
    pub output: Vec<String>,
}

const KEEP_LINES: usize = 400;

impl Running {
    pub fn start(spec: &LaunchSpec) -> Result<Self, String> {
        prune_logs(&spec.pack_dir.join("home").join("logs"), KEEP_LOGS);
        let mut cmd = spec.command()?;
        let mut child = cmd.spawn().map_err(|e| format!("cannot start powershell: {e}"))?;
        let (tx, rx) = mpsc::channel();
        let out = child.stdout.take().map(|p| (false, Box::new(p) as Box<dyn std::io::Read + Send>));
        let err = child.stderr.take().map(|p| (true, Box::new(p) as Box<dyn std::io::Read + Send>));
        for (is_err, pipe) in [out, err].into_iter().flatten() {
            let tx = tx.clone();
            std::thread::spawn(move || {
                use std::io::BufRead;
                let mut r = std::io::BufReader::new(pipe);
                let mut buf = Vec::new();
                while matches!(r.read_until(b'\n', &mut buf), Ok(n) if n > 0) {
                    let line = String::from_utf8_lossy(&buf).trim_end().to_string();
                    buf.clear();
                    if tx.send((is_err, line)).is_err() {
                        break;
                    }
                }
            });
        }
        Ok(Self { child, lines: rx, outcome: Outcome::default(), output: Vec::new() })
    }

    fn take_lines(&mut self) {
        while let Ok((is_err, l)) = self.lines.try_recv() {
            if is_err && self.outcome.error.is_none() && !l.trim().is_empty() {
                self.outcome.error = Some(l.trim().to_string());
            }
            match parse_line(&l) {
                Some(Said::Log(p)) => self.outcome.log = Some(p),
                Some(Said::Exited(c)) => self.outcome.larp = Some(c),
                None => {}
            }
            self.output.push(l);
            if self.output.len() > KEEP_LINES {
                self.output.drain(..self.output.len() - KEEP_LINES);
            }
        }
    }

    /// Reads new output; Some once the script has ended.
    pub fn poll(&mut self) -> Option<Outcome> {
        self.take_lines();
        match self.child.try_wait() {
            Ok(Some(status)) => {
                // The reader threads finish with the pipes; take what they still had.
                std::thread::sleep(std::time::Duration::from_millis(100));
                self.take_lines();
                self.outcome.script = status.code();
                self.outcome.tail = self.output.iter().rev().take(25).rev().cloned().collect();
                Some(self.outcome.clone())
            }
            Ok(None) => None,
            Err(e) => {
                self.outcome.tail = vec![format!("lost the start script: {e}")];
                Some(self.outcome.clone())
            }
        }
    }
}

/// The newest play-*.log in the pack's home\logs (when play.ps1's output did not name it).
pub fn newest_log(pack: &Path) -> Option<PathBuf> {
    let dir = pack.join("home").join("logs");
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("play-"))
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
        .map(|e| e.path())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(mode: Mode) -> LaunchSpec {
        LaunchSpec {
            pack_dir: PathBuf::from(r"C:\packs\VIMP"),
            game_dir: PathBuf::from(r"D:\Games\GTA VI\"),
            name: "Ann".into(),
            console: Console::SeriesS,
            keep_ram_gb: 40,
            run_world: true,
            rendezvous: String::new(),
            port: 30120,
            public: false,
            listing: HostListing::default(),
            license_key: Token::default(),
            master: String::new(),
            host_password: Token::default(),
            mode,
        }
    }

    fn get<'a>(env: &'a [(String, String)], k: &str) -> Option<&'a str> {
        env.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str())
    }

    fn join_of(s: &LaunchSpec) -> (String, String) {
        match s.session(1_000).unwrap().unwrap().mode {
            SessionMode::Join { target, password } => (target, password),
            m => panic!("{m:?}"),
        }
    }

    #[test]
    fn join_session() {
        let s = spec(Mode::Join { target: "10.0.0.5".into(), password: "pw".into() });
        assert_eq!(join_of(&s), ("10.0.0.5:30120".into(), "pw".into()), "a bare IP gets the port");
        let e = s.env().unwrap();
        assert_eq!(get(&e, "VIMP_NAME"), Some("Ann"));
        assert_eq!(get(&e, "VIMP_RENDEZVOUS"), None, "not set: vimp.ini's stays");
        for gone in ["VIMP_JOIN", "VIMP_HOST", "VIMP_PASSWORD", "VIMP_PUBLIC"] {
            assert_eq!(get(&e, gone), None, "{gone}: the session says it");
        }
        let sess = s.session(1_000).unwrap().unwrap();
        assert_eq!(sess.expires, 1_000 + session::TTL_S);
        assert_eq!(sess.token.len(), 32);
        // An address code is passed as the address it holds.
        let code = vimp_proto::joincode::encode_addr("192.168.1.9:30121".parse().unwrap());
        assert_eq!(join_of(&spec(Mode::Join { target: code, password: String::new() })).0, "192.168.1.9:30121");
        // A room code needs a rendezvous service.
        let mut s = spec(Mode::Join { target: "abc12o".into(), password: String::new() });
        assert!(s.session(1).unwrap_err().contains("rendezvous"));
        s.rendezvous = " rv.example.net:30199 ".into();
        assert_eq!(join_of(&s).0, "ABC120");
        assert_eq!(get(&s.env().unwrap(), "VIMP_RENDEZVOUS"), Some("rv.example.net:30199"));
        assert!(spec(Mode::Join { target: "nope!".into(), password: String::new() }).session(1).is_err());
        assert!(spec(Mode::Join { target: "  ".into(), password: String::new() }).session(1).is_err());
    }

    #[test]
    fn host_session() {
        let mut s = spec(Mode::Host);
        s.port = 30121;
        let host = |s: &LaunchSpec| match s.session(1_000).unwrap().unwrap().mode {
            SessionMode::Host(h) => h,
            m => panic!("{m:?}"),
        };
        let h = host(&s);
        assert_eq!((h.port, h.listed, h.license_key.as_str(), h.password.as_str()), (30121, false, "", ""), "not listed unless asked");
        s.public = true;
        s.license_key = Token::new("vimp_key");
        s.host_password = Token::new("secret");
        s.master = " https://m.example.dev ".into();
        s.listing = HostListing { name: "Ann's\nserver".into(), tags: "drift, chill".into(), max_players: 12, ..Default::default() };
        let h = host(&s);
        assert_eq!((h.listed, h.license_key.as_str(), h.password.as_str(), h.master.as_str()), (true, "vimp_key", "secret", "https://m.example.dev"));
        assert_eq!((h.name.as_str(), h.tags.as_str(), h.max_players), ("Ann's\nserver", "drift, chill", 12));
        // In the file, one line each.
        let back = Session::parse(&s.session(1_000).unwrap().unwrap().encode()).unwrap();
        let SessionMode::Host(b) = back.mode else { panic!() };
        assert_eq!(b.name, "Ann's server");
        assert!(!format!("{s:?}").contains("vimp_key") && !format!("{s:?}").contains("secret"), "keys and passwords stay out of logs");
    }

    #[test]
    fn story_mode_has_no_session() {
        let mut s = spec(Mode::Story);
        s.public = true;
        s.rendezvous = "rv.example.net:30199".into();
        s.listing = HostListing { name: "Mine".into(), ..Default::default() };
        assert_eq!(s.session(1).unwrap(), None, "the game stays offline");
        let c = s.command().unwrap();
        assert!(!c.get_envs().any(|(k, _)| k.to_string_lossy().starts_with("VIMP_SESSION")));
        assert_eq!(get(&s.env().unwrap(), "VIMP_NAME"), Some("Ann"));
    }

    #[test]
    fn session_files_are_written_and_old_ones_go() {
        let dir = std::env::temp_dir().join(format!("vimp-launcher-sessions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = spec(Mode::Join { target: "10.0.0.5".into(), password: String::new() }).session(1).unwrap().unwrap();
        let f = write_session(&dir, &s).unwrap();
        assert!(f.file_name().unwrap().to_string_lossy().starts_with("vimp-session-"));
        assert_eq!(Session::parse(&std::fs::read_to_string(&f).unwrap()).unwrap(), s);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn play_ps1_arguments() {
        let s = spec(Mode::Host);
        let a = s.args();
        let at = |k: &str| a.iter().position(|x| x == k).map(|i| a[i + 1].as_str());
        assert_eq!(a[..5], ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"]);
        assert!(a[5].ends_with("play.ps1"));
        assert_eq!(at("-GameDir"), Some(r"D:\Games\GTA VI"), "no trailing backslash");
        assert_eq!(at("-Name"), Some("Ann"));
        assert_eq!(at("-Console"), Some("series-s"));
        assert_eq!(at("-KeepRamGB"), Some("28"), "clamped to play.ps1's range");
        assert!(a.contains(&"-RunWorld".to_string()));
        assert!(!a.iter().any(|x| x == "-Join" || x == "-HostGame"));
        let mut s = spec(Mode::Host);
        s.run_world = false;
        assert!(!s.args().contains(&"-RunWorld".to_string()));
        let c = s.command().unwrap();
        let envs: Vec<_> = c.get_envs().map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned()))).collect();
        let file = envs.iter().find(|(k, _)| k == session::ENV_FILE).and_then(|(_, v)| v.clone()).expect("a host session");
        let token = envs.iter().find(|(k, _)| k == session::ENV_TOKEN).and_then(|(_, v)| v.clone()).unwrap();
        let back = Session::parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(back.token, token);
        assert!(matches!(back.mode, SessionMode::Host(_)));
        std::fs::remove_file(&file).unwrap();
    }

    /// The whole start path against a stub play.ps1 (in a temp folder; no game, no larp): the
    /// parameters and VIMP_* variables it gets, and the exit and log read back from its output.
    #[cfg(windows)]
    #[test]
    fn stub_play_ps1_end_to_end() {
        let dir = std::env::temp_dir().join(format!("vimp-launcher-stub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let stub = r#"param([string]$GameDir = '', [string]$Name = '', [switch]$HostGame, [string]$Join = '', [string]$Console = 'series-x', [int]$KeepRamGB = 12, [switch]$RunWorld)
$ErrorActionPreference = 'Stop'
if ($GameDir -eq 'THROW') { throw 'no game_scarlett_master.exe in THROW' }
Write-Host "args $GameDir|$Name|$Console|$KeepRamGB|$RunWorld|$Join"
Write-Host "env $env:VIMP_JOIN|$env:VIMP_HOST|$env:VIMP_STRAY"
if ($env:VIMP_SESSION_FILE) { Get-Content $env:VIMP_SESSION_FILE | ForEach-Object { Write-Host "session $_" }; Remove-Item $env:VIMP_SESSION_FILE }
Write-Host "larp ($Console), name $Name, log C:\stub\home\logs\play-1.log"
Write-Host "larp exited with 3"
"#;
        std::fs::write(dir.join("play.ps1"), stub).unwrap();
        // A stray VIMP_ variable in the launcher's own environment must not reach the game.
        unsafe { std::env::set_var("VIMP_STRAY", "leak") };
        let mut s = spec(Mode::Join { target: "abcdef".into(), password: "p w".into() });
        s.pack_dir = dir.clone();
        s.game_dir = PathBuf::from(r"D:\My Games\GTA VI");
        s.name = "Ann Lee".into();
        s.rendezvous = "127.0.0.1:30199".into();
        let run = |s: &LaunchSpec| {
            let mut r = Running::start(s).unwrap();
            let t = std::time::Instant::now();
            loop {
                if let Some(o) = r.poll() {
                    return (o, r.output.clone());
                }
                assert!(t.elapsed() < std::time::Duration::from_secs(60), "stub did not end");
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        };
        let (o, out) = run(&s);
        let all = out.join("\n");
        assert!(all.contains(r"args D:\My Games\GTA VI|Ann Lee|series-s|28|True|"), "{all}");
        assert!(all.lines().any(|l| l == "env ||"), "no old variables: {all}");
        assert!(all.lines().any(|l| l == "session target = ABCDEF"), "{all}");
        assert!(all.lines().any(|l| l == "session password = p w"), "{all}");
        assert!(!all.contains("leak"), "{all}");
        assert_eq!(o.larp, Some(3));
        assert_eq!(o.log, Some(PathBuf::from(r"C:\stub\home\logs\play-1.log")));
        assert!(o.summary().contains("code 3"), "{}", o.summary());
        // play.ps1 throwing (bad game folder): its message, not a stack line.
        s.game_dir = PathBuf::from("THROW");
        let (o, _) = run(&s);
        assert_eq!(o.larp, None);
        assert_eq!(o.script, Some(1));
        assert!(o.summary().contains("no game_scarlett_master.exe in THROW"), "{}", o.summary());
        unsafe { std::env::remove_var("VIMP_STRAY") };
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("  Bob "), "Bob");
        assert_eq!(clean_name("-HostGame"), "HostGame", "not a PowerShell switch");
        assert_eq!(clean_name("a\"b\nc"), "abc");
        assert_eq!(clean_name(""), "player");
        assert_eq!(clean_name(&"x".repeat(50)).len(), 32);
        assert_eq!(Console::parse("SERIES-S"), Console::SeriesS);
        assert_eq!(Console::parse("whatever"), Console::SeriesX);
    }

    #[test]
    fn play_output_is_understood() {
        assert_eq!(
            parse_line(r"larp (series-x), name Ann, log C:\p\home\logs\play-20261207-101010.log"),
            Some(Said::Log(PathBuf::from(r"C:\p\home\logs\play-20261207-101010.log")))
        );
        assert_eq!(parse_line("larp exited with 0"), Some(Said::Exited(0)));
        assert_eq!(parse_line("larp exited with -1073741819"), Some(Said::Exited(-1073741819)));
        assert_eq!(parse_line("First start compiles shaders"), None);
        let o = Outcome { larp: Some(-1073741819), script: Some(0), log: Some("x.log".into()), ..Default::default() };
        assert!(o.summary().contains("0xC0000005") && o.summary().contains("x.log"), "{}", o.summary());
        let o = Outcome { larp: None, script: Some(1), tail: vec!["larp is already running: close it first.".into(), String::new()], ..Default::default() };
        assert!(o.summary().contains("already running"), "{}", o.summary());
        let o = Outcome { script: Some(1), error: Some("no game_scarlett_master.exe in X".into()), tail: vec!["    + FullyQualifiedErrorId : x".into()], ..Default::default() };
        assert!(o.summary().ends_with("no game_scarlett_master.exe in X"), "{}", o.summary());
        assert!(Outcome { larp: Some(0), ..Default::default() }.ok());
    }

    #[test]
    fn two_games_get_the_pack_the_game_and_two_names() {
        let a = two_games_args(Path::new("D:\\Games\\VIMP\\"), Path::new("E:\\GTA6\\"), "Ann");
        let at = |k: &str| a.iter().position(|x| x == k).map(|i| a[i + 1].as_str());
        assert!(a[5].ends_with("tools\\two-games.ps1"), "{a:?}");
        assert_eq!((at("-Pack"), at("-GameDir"), at("-Names")), (Some("D:\\Games\\VIMP"), Some("E:\\GTA6"), Some("Ann,Ann-2")));
    }

    #[test]
    fn only_the_newest_ten_game_logs_of_each_kind_are_kept() {
        let dir = std::env::temp_dir().join(format!("vimp-prune-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let t0 = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        let make = |name: &str, age_s: u64| {
            let p = dir.join(name);
            std::fs::write(&p, b"x").unwrap();
            let f = std::fs::File::options().write(true).open(&p).unwrap();
            f.set_modified(t0 + std::time::Duration::from_secs(1000 - age_s)).unwrap();
        };
        for i in 0..13u64 {
            make(&format!("play-2026120{}-0000{i:02}.log", i % 9), i);
        }
        make("play-old.log.err", 0);
        make("ghost-a.log", 1);
        make("ghost-b.log", 2);
        make("vimp-capture-20261201-000000.txt", 900);
        make("notes.txt", 900);
        let gone = prune_logs(&dir, KEEP_LOGS);
        assert_eq!(gone.len(), 3, "{gone:?}");
        let left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left.iter().filter(|n| n.starts_with("play-") && n.ends_with(".log")).count(), 10);
        for n in ["play-2026120{}-000000.log", "play-20261202-000002.log"] {
            let n = n.replace("{}", "0");
            assert!(left.contains(&n), "the newest stay: {n} in {left:?}");
        }
        for n in ["ghost-a.log", "ghost-b.log", "vimp-capture-20261201-000000.txt", "notes.txt"] {
            assert!(left.contains(&n.to_string()), "{n}");
        }
        assert!(!left.iter().any(|n| n.contains("000012")), "the oldest go");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
