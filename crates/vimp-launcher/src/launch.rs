//! Starting the game: the pack's `play.ps1` with the launcher's settings as its parameters, and
//! vimp's settings as `VIMP_<KEY>` environment variables (they override vimp.ini).
//!
//! play.ps1 is used as it is in the packs:
//! - `-Join` is never passed: it adds `:30120` to anything without a colon, which breaks address
//!   and room codes. `VIMP_JOIN` is set instead (play.ps1 only clears `LARP_*`).
//! - `-Name` is passed: play.ps1 sets `VIMP_NAME` from it.
//! - `-GameDir` is passed, so the script never asks with `Read-Host` (there is no console).
//! - It does not end with `exit $code`: larp's exit code and the log path are read from what it
//!   prints (`larp (...), name ..., log <path>` and `larp exited with <code>`).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;

use vimp_proto::joincode::{JoinTarget, parse_join};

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
    /// Start hosting at once (the game's listen server, `VIMP_HOST=1`).
    Host,
    /// Story mode: the game with vimp loaded, neither joining nor hosting (F7 still can).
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
    /// Hosting: on the rendezvous service's public list (`VIMP_PUBLIC`).
    pub public: bool,
    /// Hosting: what the browser shows about the server (`VIMP_SERVER_*`).
    pub listing: HostListing,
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

impl HostListing {
    /// The `VIMP_SERVER_*` variables for what is set.
    pub fn env(&self) -> Vec<(String, String)> {
        let one = |v: &str| v.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().trim().to_string();
        let mut e = Vec::new();
        for (k, v) in [
            ("VIMP_SERVER_NAME", &self.name),
            ("VIMP_SERVER_DESCRIPTION", &self.description),
            ("VIMP_SERVER_TAGS", &self.tags),
            ("VIMP_SERVER_GAMETYPE", &self.gametype),
            ("VIMP_SERVER_ICON", &self.icon),
            ("VIMP_SERVER_BANNER", &self.banner),
        ] {
            let v = one(v);
            if !v.is_empty() {
                e.push((k.to_string(), v));
            }
        }
        if self.max_players != 0 {
            e.push(("VIMP_SERVER_MAX_PLAYERS".into(), self.max_players.to_string()));
        }
        e
    }
}

/// A player name as the server will take it: no control characters, 1..=32 characters; also
/// no quotes and no leading `-` (it is a PowerShell argument).
pub fn clean_name(name: &str) -> String {
    let n: String = name.chars().filter(|c| !c.is_control() && *c != '"').take(32).collect();
    let n = n.trim().trim_start_matches('-').trim();
    if n.is_empty() { "player".into() } else { n.to_string() }
}

/// What `VIMP_JOIN` gets for what the user typed: an address as `ip:port`, a room code as itself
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
    /// The `VIMP_*` variables the game gets. Every other inherited `VIMP_*` is removed, so only
    /// these and vimp.ini count.
    pub fn env(&self) -> Result<Vec<(String, String)>, String> {
        let mut e = vec![("VIMP_NAME".to_string(), clean_name(&self.name)), ("VIMP_PORT".to_string(), self.port.to_string())];
        match &self.mode {
            Mode::Join { target, password } => {
                e.push(("VIMP_JOIN".into(), join_value(target, self.port, &self.rendezvous)?));
                // vimp.ini may say host = 1, and the plugin checks host first.
                e.push(("VIMP_HOST".into(), "0".into()));
                e.push(("VIMP_PASSWORD".into(), password.clone()));
            }
            Mode::Host => {
                e.push(("VIMP_HOST".into(), "1".into()));
                e.push(("VIMP_JOIN".into(), String::new()));
                e.push(("VIMP_PUBLIC".into(), if self.public && !self.rendezvous.trim().is_empty() { "1" } else { "0" }.into()));
                e.extend(self.listing.env());
            }
            Mode::Story => {
                // vimp.ini may say host = 1 or join = ...: both are cleared.
                e.push(("VIMP_HOST".into(), "0".into()));
                e.push(("VIMP_JOIN".into(), String::new()));
            }
        }
        if !self.rendezvous.trim().is_empty() {
            e.push(("VIMP_RENDEZVOUS".into(), self.rendezvous.trim().to_string()));
        }
        Ok(e)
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

    /// The command, ready to spawn (no console window, stdin closed, output piped).
    pub fn command(&self) -> Result<Command, String> {
        let env = self.env()?;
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
            mode,
        }
    }

    fn get<'a>(env: &'a [(String, String)], k: &str) -> Option<&'a str> {
        env.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str())
    }

    #[test]
    fn join_env() {
        let s = spec(Mode::Join { target: "10.0.0.5".into(), password: "pw".into() });
        let e = s.env().unwrap();
        assert_eq!(get(&e, "VIMP_JOIN"), Some("10.0.0.5:30120"), "a bare IP gets the port");
        assert_eq!(get(&e, "VIMP_HOST"), Some("0"));
        assert_eq!(get(&e, "VIMP_PASSWORD"), Some("pw"));
        assert_eq!(get(&e, "VIMP_NAME"), Some("Ann"));
        assert_eq!(get(&e, "VIMP_RENDEZVOUS"), None, "not set: vimp.ini's stays");
        // An address code is passed as the address it holds.
        let code = vimp_proto::joincode::encode_addr("192.168.1.9:30121".parse().unwrap());
        let s = spec(Mode::Join { target: code, password: String::new() });
        assert_eq!(get(&s.env().unwrap(), "VIMP_JOIN"), Some("192.168.1.9:30121"));
        // A room code needs a rendezvous service.
        let mut s = spec(Mode::Join { target: "abc12o".into(), password: String::new() });
        assert!(s.env().unwrap_err().contains("rendezvous"));
        s.rendezvous = " rv.example.net:30199 ".into();
        let e = s.env().unwrap();
        assert_eq!(get(&e, "VIMP_JOIN"), Some("ABC120"));
        assert_eq!(get(&e, "VIMP_RENDEZVOUS"), Some("rv.example.net:30199"));
        assert!(spec(Mode::Join { target: "nope!".into(), password: String::new() }).env().is_err());
        assert!(spec(Mode::Join { target: "  ".into(), password: String::new() }).env().is_err());
    }

    #[test]
    fn host_env() {
        let mut s = spec(Mode::Host);
        s.port = 30121;
        let e = s.env().unwrap();
        assert_eq!(get(&e, "VIMP_HOST"), Some("1"));
        assert_eq!(get(&e, "VIMP_JOIN"), Some(""), "a join= in vimp.ini does not apply");
        assert_eq!(get(&e, "VIMP_PORT"), Some("30121"));
        assert_eq!(get(&e, "VIMP_PASSWORD"), None, "the host's own client keeps vimp.ini's password");
        assert_eq!(get(&e, "VIMP_PUBLIC"), Some("0"), "not listed unless asked");
        s.public = true;
        assert_eq!(get(&s.env().unwrap(), "VIMP_PUBLIC"), Some("0"), "listing needs a rendezvous service");
        s.rendezvous = "rv.example.net:30199".into();
        assert_eq!(get(&s.env().unwrap(), "VIMP_PUBLIC"), Some("1"));
        // The browser's details: only what is set (vimp.ini's, else server.cfg's, otherwise).
        assert!(!s.env().unwrap().iter().any(|(k, _)| k.starts_with("VIMP_SERVER_")));
        s.listing = HostListing { name: "Ann's\nserver".into(), tags: "drift, chill".into(), max_players: 12, ..Default::default() };
        let e = s.env().unwrap();
        assert_eq!(get(&e, "VIMP_SERVER_NAME"), Some("Ann's server"));
        assert_eq!(get(&e, "VIMP_SERVER_TAGS"), Some("drift, chill"));
        assert_eq!(get(&e, "VIMP_SERVER_MAX_PLAYERS"), Some("12"));
        assert_eq!(get(&e, "VIMP_SERVER_DESCRIPTION"), None);
        // Joining does not send them.
        s.mode = Mode::Join { target: "10.0.0.5".into(), password: String::new() };
        assert!(!s.env().unwrap().iter().any(|(k, _)| k.starts_with("VIMP_SERVER_")));
    }

    #[test]
    fn story_mode_env() {
        let mut s = spec(Mode::Story);
        s.public = true;
        s.rendezvous = "rv.example.net:30199".into();
        s.listing = HostListing { name: "Mine".into(), ..Default::default() };
        let e = s.env().unwrap();
        assert_eq!(get(&e, "VIMP_HOST"), Some("0"), "vimp.ini's host = 1 does not count");
        assert_eq!(get(&e, "VIMP_JOIN"), Some(""), "nor its join");
        assert_eq!(get(&e, "VIMP_PUBLIC"), None);
        assert!(!e.iter().any(|(k, _)| k.starts_with("VIMP_SERVER_") || k == "VIMP_PASSWORD"));
        assert_eq!(get(&e, "VIMP_NAME"), Some("Ann"));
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
        assert!(envs.contains(&("VIMP_HOST".into(), Some("1".into()))));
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
Write-Host "env $env:VIMP_JOIN|$env:VIMP_HOST|$env:VIMP_PASSWORD|$env:VIMP_STRAY"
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
        assert!(all.lines().any(|l| l == "env ABCDEF|0|p w|"), "{all}");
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
}
