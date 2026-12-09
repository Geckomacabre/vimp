//! vimp launcher: the window. A server browser (internet list, LAN, favourites, history, direct
//! connect) with a detail panel and a connecting screen, Host, the pack check, pack updates,
//! saves (import, back up) and settings; the game is started through the pack's play.ps1 (see
//! launch.rs), the pack is kept up to date from GitHub Releases (see update.rs), saves are found,
//! imported and backed up by saves.rs. The look is in theme.rs, the list's filters in list.rs.
//!
//! `--demo` shows invented servers and starts nothing (see demo.rs); `--shot <file.png>` saves
//! the window's first settled frame and closes (for screenshots without touching the screen).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, CornerRadius, Rect, RichText, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};
use eframe::egui::text::{LayoutJob, TextFormat, TextWrapping};
use vimp_launcher::browser::{Browser, Status, Verdict, key_of, resolve};
use vimp_launcher::launch::{Console, KEEP_RAM_MAX, LaunchSpec, Mode, Outcome, Running, Said, clean_name, newest_log, parse_line};
use vimp_launcher::list::{self, Row, SortBy};
use vimp_launcher::pack::{self, PackReport};
use vimp_launcher::query::TIMEOUT;
use vimp_launcher::saves::{self, Found, Imported, Layout, When};
use vimp_launcher::settings::{self, Settings};
use vimp_launcher::theme::{self, AMBER, CARD, CYAN, DIM, FAINT, GREEN, Icon, LINE, PANEL, PINK, RED, TEXT, bold_font, font};
use vimp_launcher::update::{self, Applied, Feed, Token};
use vimp_proto::status::ServerInfo;

const REFRESH_EVERY: Duration = Duration::from_secs(20);
const RAIL_W: f32 = 76.0;
const DETAIL_W: f32 = 380.0;
const ROW_H: f32 = 58.0;

/// What the update thread tells the window.
enum UpdMsg {
    Off(String),
    Progress(String, f32),
    /// The newest release: its version, its protocol and the size of what it changes here.
    Latest { version: String, protocol: Option<u16>, changes: Vec<String> },
    UpToDate,
    Done(Result<Applied, String>),
}

/// Where the pack's update stands.
#[derive(Clone)]
enum Upd {
    Off(String),
    Checking(String, f32),
    UpToDate,
    Updated(Applied),
    Failed(String),
}

impl Upd {
    fn busy(&self) -> bool {
        matches!(self, Upd::Checking(..))
    }
}

/// Checks the pack against the newest release and installs what changed, on its own thread.
fn spawn_update(pack: PathBuf, token: Option<Token>, self_exe: Option<PathBuf>, after_update: bool) -> mpsc::Receiver<UpdMsg> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let send = |m: UpdMsg| {
            let _ = tx.send(m);
        };
        if let Err(off) = update::eligible(&pack) {
            return send(UpdMsg::Off(off));
        }
        // What an earlier update left (the old launcher, once it has exited).
        if after_update {
            update::clean_up_after_update(&pack, Duration::from_secs(10));
        } else {
            update::clean_up(&pack);
        }
        send(UpdMsg::Progress("checking for updates".into(), 0.0));
        let feed = Feed::github(token);
        let checked = match update::check(&pack, &feed) {
            Ok(c) => c,
            Err(e) => return send(UpdMsg::Done(Err(e))),
        };
        send(UpdMsg::Latest { version: checked.latest.version.clone(), protocol: checked.latest.protocol, changes: checked.plan.lines() });
        if checked.plan.is_empty() {
            return send(UpdMsg::UpToDate);
        }
        let mut progress = |line: String, f: f32| {
            let _ = tx.send(UpdMsg::Progress(line, f));
        };
        let r = update::apply(&pack, &feed, &checked, self_exe.as_deref(), &mut progress);
        send(UpdMsg::Done(r));
    });
    rx
}

/// What a saves job (a dialog, a search, an import, a backup) tells the window.
enum SavesMsg {
    /// The player closed the dialog without choosing.
    Cancelled,
    Progress(String),
    Found(Result<Found, String>),
    Imported(Result<Imported, String>),
    BackedUp(Result<String, String>),
}

/// The saves panel and the import dialog.
#[derive(Default)]
struct SavesUi {
    rx: Option<mpsc::Receiver<SavesMsg>>,
    /// What the running job is doing.
    busy: Option<String>,
    /// A folder or zip typed or pasted by the player.
    path: String,
    /// Saves found, waiting for the player's yes.
    found: Option<Found>,
    bring_settings: bool,
    bring_cache: bool,
    /// The last result, for the player.
    note: Option<(String, Color32)>,
    /// Upstream larp's folder, when it has saves.
    public_larp: Option<PathBuf>,
}

/// The pages of the left rail.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Home,
    Servers,
    Favourites,
    History,
    Saves,
    Settings,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Page::Home => "Home",
            Page::Servers => "Servers",
            Page::Favourites => "Favourites",
            Page::History => "History",
            Page::Saves => "Saves",
            Page::Settings => "Settings",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Page::Home => Icon::Home,
            Page::Servers => Icon::Servers,
            Page::Favourites => Icon::Star,
            Page::History => Icon::History,
            Page::Saves => Icon::Saves,
            Page::Settings => Icon::Settings,
        }
    }

    fn lists(self) -> bool {
        matches!(self, Page::Servers | Page::Favourites | Page::History)
    }
}

/// Which servers the Servers page lists.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Source {
    All,
    Internet,
    Lan,
}

/// The steps of the connecting screen.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Phase {
    /// Asking the server for its status (the join rule waits for it).
    Server,
    Pack,
    Starting,
    Joining,
    Joined,
    Failed(String),
}

impl Phase {
    fn step(&self) -> usize {
        match self {
            Phase::Server => 0,
            Phase::Pack => 1,
            Phase::Starting => 2,
            Phase::Joining => 3,
            Phase::Joined => 4,
            Phase::Failed(_) => 0,
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "server" => Phase::Server,
            "pack" => Phase::Pack,
            "starting" => Phase::Starting,
            "joining" => Phase::Joining,
            "joined" => Phase::Joined,
            "failed" => Phase::Failed(format!(
                "refused: this server runs protocol {}, your pack's vimp.asi speaks {}. Both need the same pack.",
                vimp_proto::PROTOCOL_VERSION - 1,
                vimp_proto::PROTOCOL_VERSION
            )),
            _ => return None,
        })
    }
}

/// The connecting screen over the window.
struct Connect {
    key: String,
    name: String,
    opened: Instant,
    /// The game was started for this join.
    launched: bool,
    /// The last step reached before a failure (to show where it stopped).
    reached: usize,
    /// When the server was last asked whether we are in.
    asked: Option<Instant>,
    joined_at: Option<Instant>,
    /// Demo: a fixed step (screenshots), or a made-up progression.
    demo: bool,
    frozen: Option<Phase>,
}

/// Demo mode: invented rows, nothing asked, started or saved.
struct Demo {
    rows: Vec<Row>,
}

/// `--shot`: save a frame and close.
struct Shot {
    path: PathBuf,
    asked: bool,
    done: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

struct App {
    exe_dir: PathBuf,
    ini_path: PathBuf,
    settings: Settings,
    dirty: Option<Instant>,
    browser: Browser,
    page: Page,
    source: Source,
    selected: Option<String>,
    direct: String,
    password: String,
    pack: PackReport,
    pack_at: Instant,
    refreshed: Option<Instant>,
    game: Option<Running>,
    outcome: Option<Outcome>,
    message: Option<(String, Color32)>,
    show_output: bool,
    /// A Connect waiting for the server's status: (target, since).
    pending: Option<(String, Instant)>,
    upd: Upd,
    upd_rx: Option<mpsc::Receiver<UpdMsg>>,
    /// The newest release: version and protocol (once a check has read it).
    latest: Option<(String, Option<u16>)>,
    /// What the newest release changes here (shown while it installs).
    upd_changes: Vec<String>,
    /// The launcher as it was started (its path still holds the newest launcher after an update).
    self_exe: Option<PathBuf>,
    /// Restart into the new launcher at the next frame.
    restart_from: Option<String>,
    /// The installed release (the stamp's version), read with the pack check.
    installed: Option<String>,
    saves: SavesUi,
    /// Each server's last answer, shown while it is asked again.
    last: HashMap<String, (ServerInfo, u32)>,
    connect: Option<Connect>,
    demo: Option<Demo>,
    shot: Option<Shot>,
    started: Instant,
    styled: bool,
}

fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_else(|| PathBuf::from("."))
}

/// The command line: `--demo`, `--page <p>`, `--select <n|key>`, `--connect <phase>`,
/// `--search <text>`, `--shot <png>`, `--size <WxH>`, `--pos <x,y>`; `--after-update <from>` from the updater.
#[derive(Default)]
struct Args {
    demo: bool,
    page: Option<String>,
    select: Option<String>,
    connect: Option<String>,
    search: Option<String>,
    shot: Option<PathBuf>,
    size: Option<[f32; 2]>,
    pos: Option<[f32; 2]>,
    after_update: Option<String>,
}

fn args() -> Args {
    let mut a = Args::default();
    let mut it = std::env::args().skip(1).peekable();
    while let Some(x) = it.next() {
        match x.as_str() {
            "--demo" => a.demo = true,
            "--page" => a.page = it.next(),
            "--select" => a.select = it.next(),
            "--connect" => a.connect = it.next(),
            "--search" => a.search = it.next(),
            "--shot" => a.shot = it.next().map(PathBuf::from),
            "--size" => {
                a.size = it.next().and_then(|s| {
                    let (w, h) = s.split_once('x')?;
                    Some([w.parse().ok()?, h.parse().ok()?])
                })
            }
            "--pos" => {
                a.pos = it.next().and_then(|s| {
                    let (x, y) = s.split_once(',')?;
                    Some([x.trim().parse().ok()?, y.trim().parse().ok()?])
                })
            }
            s if s == update::AFTER_UPDATE => a.after_update = Some(it.next().unwrap_or_default()),
            _ => {}
        }
    }
    a
}

impl App {
    fn new(a: &Args) -> Self {
        let exe_dir = exe_dir();
        let ini_path = exe_dir.join(settings::FILE);
        let demo = a.demo.then(|| Demo { rows: vimp_launcher::demo::rows() });
        let mut settings = if demo.is_some() {
            let host = vimp_launcher::launch::HostListing {
                name: "^6Player's ^7Night Drive".into(),
                description: "Slow cruises along the beach, photo stops, no racing.".into(),
                tags: "cruise, chill, eu".into(),
                gametype: "Cruise".into(),
                max_players: 16,
                ..Default::default()
            };
            Settings { name: "Player".into(), host, ..Default::default() }
        } else {
            Settings::load(&ini_path)
        };
        let browser = if demo.is_some() { Browser::offline(settings.port) } else { Browser::new(settings.port) };
        if let Some(d) = &demo {
            for r in d.rows.iter().filter(|r| r.favourite) {
                settings.toggle_favourite(&r.key, &list::plain(&r.name));
            }
            for k in vimp_launcher::demo::recent().into_iter().rev() {
                let name = d.rows.iter().find(|r| r.key == k).map(|r| list::plain(&r.name)).unwrap_or_default();
                settings.add_recent(k, &name);
            }
        }
        let (page, source) = match settings.tab.as_str() {
            "home" => (Page::Home, Source::All),
            "favourites" => (Page::Favourites, Source::All),
            "recent" => (Page::History, Source::All),
            "public" | "internet" => (Page::Servers, Source::Internet),
            "lan" => (Page::Servers, Source::Lan),
            _ => (Page::Servers, Source::All),
        };
        let mut app = Self {
            exe_dir,
            ini_path,
            settings,
            dirty: None,
            browser,
            page,
            source,
            selected: None,
            direct: String::new(),
            password: String::new(),
            pack: PackReport::default(),
            pack_at: Instant::now(),
            refreshed: None,
            game: None,
            outcome: None,
            message: None,
            show_output: false,
            pending: None,
            upd: if demo.is_some() { Upd::UpToDate } else { Upd::Checking("starting".into(), 0.0) },
            upd_rx: None,
            latest: None,
            upd_changes: Vec::new(),
            self_exe: std::env::current_exe().ok(),
            restart_from: None,
            installed: None,
            saves: SavesUi { public_larp: saves::public_larp_dir(), ..Default::default() },
            last: HashMap::new(),
            connect: None,
            demo,
            shot: a.shot.clone().map(|path| Shot { path, asked: false, done: Default::default() }),
            started: Instant::now(),
            styled: false,
        };
        for s in app.settings.favourites.iter().chain(app.settings.recent.iter()) {
            app.browser.ensure(&s.target);
        }
        if let Some(p) = &a.page {
            app.page = match p.as_str() {
                "home" => Page::Home,
                "favourites" => Page::Favourites,
                "history" => Page::History,
                "saves" => Page::Saves,
                "settings" => Page::Settings,
                _ => Page::Servers,
            };
            if p == "lan" {
                app.source = Source::Lan;
            } else if p == "internet" {
                app.source = Source::Internet;
            }
        }
        if let Some(s) = &a.search {
            app.settings.filters.search = s.clone();
        }
        if app.demo.is_some() {
            app.installed = Some("demo".into());
            app.message = Some(("Demo mode: invented servers; nothing is started or saved.".into(), CYAN));
            let rows = app.all_rows();
            app.selected = a.select.as_ref().map(|s| s.parse::<usize>().ok().and_then(|i| app.visible_rows().get(i).map(|r| r.key.clone())).unwrap_or_else(|| s.clone()));
            if let Some(ph) = a.connect.as_deref() {
                let key = app.selected.clone().or_else(|| rows.first().map(|r| r.key.clone())).unwrap_or_default();
                app.open_connect(&key);
                if let Some(c) = app.connect.as_mut() {
                    c.frozen = Phase::parse(ph);
                    if matches!(c.frozen, Some(Phase::Failed(_))) {
                        c.reached = 0;
                    }
                }
            }
            return app;
        }
        app.recheck_pack();
        app.message = app.browser.error.clone().map(|e| (e, RED));
        if let Some(from) = &a.after_update {
            app.message = Some((format!("the launcher was updated (from {})", if from.is_empty() { "an older one" } else { from }), GREEN));
        }
        app.check_updates(a.after_update.is_some());
        app
    }

    fn check_updates(&mut self, after_update: bool) {
        if self.upd_rx.is_some() || self.game.is_some() || self.demo.is_some() {
            return;
        }
        self.upd = Upd::Checking("checking for updates".into(), 0.0);
        self.upd_changes.clear();
        let token = update::token(&self.settings.update_token);
        self.upd_rx = Some(spawn_update(self.pack_dir(), token, self.self_exe.clone(), after_update));
    }

    fn poll_updates(&mut self) {
        let Some(rx) = &self.upd_rx else { return };
        let mut finished = false;
        loop {
            match rx.try_recv() {
                Ok(UpdMsg::Off(why)) => {
                    self.upd = Upd::Off(why);
                    finished = true;
                }
                Ok(UpdMsg::Progress(line, f)) => self.upd = Upd::Checking(line, f),
                Ok(UpdMsg::Latest { version, protocol, changes }) => {
                    self.latest = Some((version, protocol));
                    self.upd_changes = changes;
                }
                Ok(UpdMsg::UpToDate) => {
                    self.upd = Upd::UpToDate;
                    finished = true;
                }
                Ok(UpdMsg::Done(r)) => {
                    match r {
                        Ok(a) => {
                            self.message = Some((format!("pack updated to {}", a.to), GREEN));
                            if a.self_replaced {
                                self.restart_from = Some(a.from.clone().unwrap_or_default());
                            }
                            self.upd = Upd::Updated(a);
                        }
                        Err(e) => self.upd = Upd::Failed(e),
                    }
                    finished = true;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    if self.upd.busy() {
                        self.upd = Upd::Failed("the update check stopped unexpectedly".into());
                    }
                    finished = true;
                    break;
                }
            }
        }
        if finished {
            self.upd_rx = None;
            self.recheck_pack();
        }
    }

    fn pack_dir(&self) -> PathBuf {
        if self.settings.pack_dir.trim().is_empty() { self.exe_dir.clone() } else { pack::clean_dir(&self.settings.pack_dir) }
    }

    fn recheck_pack(&mut self) {
        if self.demo.is_some() {
            return;
        }
        self.pack = pack::check(&self.pack_dir(), &self.settings.game_dir);
        self.installed = vimp_launcher::manifest::Manifest::read_stamp(&self.pack.dir).and_then(Result::ok).map(|m| m.version);
        self.pack_at = Instant::now();
    }

    /// The rendezvous service: the launcher's setting, else the pack's vimp.ini's.
    fn rendezvous(&self) -> String {
        let own = self.settings.rendezvous.trim();
        if own.is_empty() { self.pack.ini_rendezvous.trim().to_string() } else { own.to_string() }
    }

    fn ours(&self) -> u16 {
        if self.demo.is_some() { vimp_proto::PROTOCOL_VERSION } else { self.pack.protocol() }
    }

    fn changed(&mut self) {
        if self.demo.is_none() {
            self.dirty = Some(Instant::now());
        }
    }

    fn save_now(&mut self) {
        if self.demo.is_some() {
            self.dirty = None;
            return;
        }
        if let Err(e) = self.settings.save(&self.ini_path) {
            self.message = Some((format!("cannot save {}: {e}", self.ini_path.display()), RED));
        }
        self.dirty = None;
    }

    fn refresh(&mut self) {
        if self.demo.is_some() {
            self.refreshed = Some(Instant::now());
            return;
        }
        let rv = resolve(&self.rendezvous());
        let keep: Vec<String> = self
            .settings
            .favourites
            .iter()
            .chain(self.settings.recent.iter())
            .filter_map(|s| key_of(&s.target, self.settings.port))
            .chain(key_of(&self.direct, self.settings.port))
            .collect();
        self.browser.default_port = self.settings.port;
        self.browser.refresh(rv, self.settings.show_public, &keep, Instant::now());
        self.refreshed = Some(Instant::now());
    }

    fn spec(&self, mode: Mode) -> LaunchSpec {
        LaunchSpec {
            pack_dir: self.pack.dir.clone(),
            game_dir: self.pack.game_dir.clone(),
            name: self.settings.name.clone(),
            console: self.settings.console,
            keep_ram_gb: self.settings.keep_ram_gb,
            run_world: self.settings.run_world,
            rendezvous: self.rendezvous(),
            port: self.settings.port,
            public: self.settings.list_my_server,
            listing: self.settings.host.clone(),
            mode,
        }
    }

    /// Why the game cannot start now, if it cannot.
    fn blocked(&self) -> Option<String> {
        if self.demo.is_some() {
            return None;
        }
        if self.game.is_some() {
            return Some("the game is running".into());
        }
        if self.pending.is_some() {
            return Some("asking the server first".into());
        }
        if self.upd.busy() {
            return Some("updating the pack: wait a moment".into());
        }
        if self.restart_from.is_some() {
            return Some("restarting the updated launcher".into());
        }
        self.pack.problems().into_iter().next()
    }

    fn start(&mut self, mode: Mode) -> bool {
        if self.demo.is_some() {
            return false; // the demo never starts anything
        }
        self.recheck_pack();
        if let Some(why) = self.blocked() {
            self.message = Some((why, RED));
            return false;
        }
        let spec = self.spec(mode);
        match Running::start(&spec) {
            Ok(r) => {
                self.game = Some(r);
                self.outcome = None;
                true
            }
            Err(e) => {
                self.message = Some((e, RED));
                false
            }
        }
    }

    /// Connect: the server is asked first if its status is not in (a refresh may be under way),
    /// then the join rule decides (see `join_decision`).
    fn join(&mut self, target: &str) {
        let Some(key) = key_of(target, self.settings.port) else {
            self.message = Some((format!("not an address or code: {}", target.trim()), RED));
            return;
        };
        if self.browser.get(&key).is_none_or(|e| e.status == Status::NotAsked) {
            self.browser.ensure(&key);
            self.browser.ask(&key, resolve(&self.rendezvous()), Instant::now());
        }
        self.pending = Some((key, Instant::now()));
        self.try_pending();
    }

    fn try_pending(&mut self) {
        use vimp_launcher::browser::{JoinDecision, join_decision, verdict};
        let Some((key, since)) = self.pending.clone() else { return };
        let status = self.browser.get(&key).map_or(Status::NotAsked, |e| e.status.clone());
        let mut decision = join_decision(&status, self.pack.protocol(), !self.password.is_empty());
        if decision == JoinDecision::Wait {
            if since.elapsed() < TIMEOUT + Duration::from_millis(500) {
                self.message = Some((format!("asking {key} first..."), AMBER));
                return;
            }
            decision = JoinDecision::Go(Some("the server did not answer the status query; trying to join anyway".into()));
        }
        self.pending = None;
        let note = match decision {
            JoinDecision::Refuse(why) => {
                let advice = match verdict(&status, self.pack.protocol()) {
                    Verdict::Mismatch { server, ours } => format!(" {}", update::mismatch_advice(server, ours, self.latest_protocol())),
                    _ => String::new(),
                };
                self.message = Some((format!("{why}{advice}"), RED));
                return;
            }
            JoinDecision::Go(note) => note,
            JoinDecision::Wait => None,
        };
        let name = self.browser.get(&key).and_then(|e| e.info()).map(|i| i.hostname.clone()).unwrap_or_default();
        if self.start(Mode::Join { target: key.clone(), password: self.password.clone() }) {
            self.settings.add_recent(&key, &name);
            self.changed();
            let msg = format!("starting the game, joining {}{}", if name.is_empty() { key.clone() } else { format!("{name} ({key})") }, note.map(|n| format!(" ({n})")).unwrap_or_default());
            self.message = Some((msg, GREEN));
        }
    }

    fn host(&mut self) {
        if self.demo.is_some() {
            self.message = Some(("Demo mode: hosting is not started.".into(), CYAN));
            return;
        }
        if self.start(Mode::Host) {
            self.message = Some((format!("starting the game as host on UDP {}", self.settings.port), GREEN));
        }
    }

    fn latest_protocol(&self) -> Option<u16> {
        self.latest.as_ref().and_then(|(_, p)| *p)
    }

    fn tick(&mut self) {
        if self.demo.is_some() {
            return;
        }
        self.poll_updates();
        self.poll_saves();
        let now = Instant::now();
        if let Some(g) = self.game.as_mut()
            && let Some(mut o) = g.poll()
        {
            if o.log.is_none() && !o.ok() {
                o.log = newest_log(&self.pack.dir);
            }
            self.message = Some((o.summary(), if o.ok() { GREEN } else { RED }));
            self.outcome = Some(o);
            self.game = None;
        }
        for (target, name) in self.browser.poll(now) {
            if self.settings.rename(&target, &name) {
                self.changed();
            }
        }
        for e in &self.browser.entries {
            if let Status::Up { info, ping_ms } = &e.status {
                self.last.insert(e.target.clone(), (info.clone(), *ping_ms));
            }
        }
        if self.pending.is_some() {
            self.try_pending();
        }
        if self.refreshed.is_none_or(|t| now.saturating_duration_since(t) >= REFRESH_EVERY) && self.page != Page::Settings {
            self.refresh();
        }
        if now.saturating_duration_since(self.pack_at) >= Duration::from_secs(5) {
            self.recheck_pack();
        }
        if self.dirty.is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_millis(600)) {
            self.save_now();
        }
    }

    fn saved_name(&self, target: &str) -> String {
        self.settings.favourites.iter().chain(self.settings.recent.iter()).find(|s| s.target.eq_ignore_ascii_case(target)).map(|s| s.name.clone()).unwrap_or_default()
    }

    /// Every known server as a row.
    fn all_rows(&self) -> Vec<Row> {
        if let Some(d) = &self.demo {
            return d
                .rows
                .iter()
                .cloned()
                .map(|mut r| {
                    r.favourite = self.settings.is_favourite(&r.key);
                    r
                })
                .collect();
        }
        self.browser
            .entries
            .iter()
            .map(|e| Row::of(e, self.last.get(&e.target).map(|(i, p)| (i, *p)), &self.saved_name(&e.target), self.settings.is_favourite(&e.target)))
            .collect()
    }

    fn row(&self, key: &str) -> Option<Row> {
        self.all_rows().into_iter().find(|r| r.key == key)
    }

    /// The rows of the page shown (before filters).
    fn page_rows(&self) -> Vec<Row> {
        let all = self.all_rows();
        let port = self.settings.port;
        let saved = |list: &[settings::Saved]| -> Vec<Row> {
            list.iter()
                .filter_map(|s| if self.demo.is_some() { Some(s.target.clone()) } else { key_of(&s.target, port) })
                .filter_map(|k| all.iter().find(|r| r.key == k).cloned())
                .collect()
        };
        match self.page {
            Page::Favourites => saved(&self.settings.favourites),
            Page::History => saved(&self.settings.recent),
            _ => match self.source {
                Source::All => all,
                Source::Internet => all.into_iter().filter(|r| r.public).collect(),
                Source::Lan => all.into_iter().filter(|r| r.lan).collect(),
            },
        }
    }

    /// The rows shown, filtered and sorted (History keeps its order unless sorted by name/ping).
    fn visible_rows(&self) -> Vec<Row> {
        let rows = self.page_rows();
        list::visible(&rows, &self.settings.filters, self.ours()).into_iter().map(|i| rows[i].clone()).collect()
    }

    fn set_page(&mut self, p: Page) {
        if self.page == p {
            return;
        }
        self.page = p;
        self.remember_tab();
        if p.lists() && self.demo.is_none() {
            self.refresh();
        }
    }

    fn remember_tab(&mut self) {
        let tab = match (self.page, self.source) {
            (Page::Home, _) => "home",
            (Page::Favourites, _) => "favourites",
            (Page::History, _) => "recent",
            (Page::Servers, Source::Internet) => "public",
            (Page::Servers, Source::Lan) => "lan",
            (Page::Servers, Source::All) => "all",
            _ => return,
        };
        if self.settings.tab != tab {
            self.settings.tab = tab.into();
            self.changed();
        }
    }

    fn toggle_favourite(&mut self, key: &str) {
        let name = self.row(key).map(|r| list::plain(&r.name)).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| self.saved_name(key));
        self.settings.toggle_favourite(key, &name);
        self.changed();
    }
}

/// The connecting screen.
impl App {
    fn open_connect(&mut self, key: &str) {
        let name = self.row(key).map(|r| r.title()).unwrap_or_else(|| key.to_string());
        self.connect = Some(Connect { key: key.to_string(), name, opened: Instant::now(), launched: false, reached: 0, asked: None, joined_at: None, demo: self.demo.is_some(), frozen: None });
        if self.demo.is_none() {
            self.join(key);
        }
    }

    /// Connect pressed on a server (or typed in Direct connect).
    fn connect_to(&mut self, target: &str) {
        let key = if self.demo.is_some() { Some(target.trim().to_string()) } else { key_of(target, self.settings.port) };
        let Some(key) = key else {
            self.message = Some((format!("not an address or code: {}", target.trim()), RED));
            return;
        };
        if let Some(why) = self.blocked() {
            self.message = Some((why, RED));
            return;
        }
        if self.demo.is_none() {
            self.browser.ensure(&key);
        }
        self.selected = Some(key.clone());
        self.open_connect(&key);
    }

    /// Where the join stands, from the launcher's own state (pending, game, output, answers).
    fn phase(&self, c: &Connect) -> Phase {
        if let Some(f) = &c.frozen {
            return f.clone();
        }
        if c.demo {
            let t = c.opened.elapsed().as_secs_f32();
            return match t {
                t if t < 1.4 => Phase::Server,
                t if t < 2.2 => Phase::Pack,
                t if t < 5.5 => Phase::Starting,
                t if t < 9.0 => Phase::Joining,
                _ => Phase::Joined,
            };
        }
        if self.pending.as_ref().is_some_and(|(k, _)| *k == c.key) {
            return Phase::Server;
        }
        if let Some(g) = &self.game {
            if c.joined_at.is_some() {
                return Phase::Joined;
            }
            let larp_up = g.output.iter().any(|l| matches!(parse_line(l), Some(Said::Log(_))));
            return if larp_up { Phase::Joining } else { Phase::Starting };
        }
        if c.launched {
            return match &self.outcome {
                Some(o) if o.ok() => Phase::Failed("The game closed.".into()),
                Some(o) => Phase::Failed(o.summary()),
                None => Phase::Failed("The game's start script ended.".into()),
            };
        }
        Phase::Failed(self.message.as_ref().map(|(m, _)| m.clone()).unwrap_or_else(|| "The game was not started.".into()))
    }

    /// Follows the join: notes the start, asks the server whether we are in yet.
    fn track_connect(&mut self) {
        let Some(mut c) = self.connect.take() else { return };
        if self.game.is_some() {
            c.launched = true;
        }
        let ph = self.phase(&c);
        if !matches!(ph, Phase::Failed(_)) {
            c.reached = ph.step();
        }
        if ph == Phase::Joining && self.demo.is_none() {
            let me = clean_name(&self.settings.name);
            if self.row(&c.key).is_some_and(|r| r.players.iter().any(|p| p.eq_ignore_ascii_case(&me))) {
                c.joined_at = Some(Instant::now());
            } else if c.asked.is_none_or(|t| t.elapsed() >= Duration::from_secs(3)) {
                c.asked = Some(Instant::now());
                self.browser.ask(&c.key, resolve(&self.rendezvous()), Instant::now());
            }
        }
        if c.demo && ph == Phase::Joined && c.frozen.is_none() && c.joined_at.is_none() {
            c.joined_at = Some(Instant::now());
        }
        // Joined: the screen goes by itself.
        if c.joined_at.is_some_and(|t| t.elapsed() >= Duration::from_millis(2500)) && c.frozen.is_none() {
            return;
        }
        self.connect = Some(c);
    }

    fn connect_overlay(&mut self, ctx: &egui::Context) {
        let Some(c) = &self.connect else { return };
        let ph = self.phase(c);
        let row = self.row(&c.key);
        let name = c.name.clone();
        let (reached, failed) = match &ph {
            Phase::Failed(why) => (c.reached, Some(why.clone())),
            p => (p.step(), None),
        };
        let output_line = self.game.as_ref().and_then(|g| g.output.iter().rev().find(|l| !l.trim().is_empty()).cloned());
        let mut cancel = false;
        let screen = ctx.content_rect();
        egui::Area::new(egui::Id::unique("connect-overlay")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
            let (r, _) = ui.allocate_exact_size(screen.size(), Sense::click_and_drag());
            let p = ui.painter();
            p.rect_filled(r, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(9, 9, 13, 250));
            // A soft glow of the server's colour behind the card.
            let card = Rect::from_center_size(r.center(), vec2(520.0, 500.0));
            for i in 0..8 {
                let grow = 4.0 + i as f32 * 8.0;
                p.rect_filled(card.expand(grow), CornerRadius::same((16.0 + grow) as u8), PINK.gamma_multiply(0.007));
            }
            p.rect(card, CornerRadius::same(16), theme::PANEL, Stroke::new(1.0, LINE), StrokeKind::Inside);
            let banner = Rect::from_min_size(card.min + vec2(8.0, 8.0), vec2(card.width() - 16.0, 104.0));
            let clip = p.with_clip_rect(banner);
            theme::drawn_banner(&clip, banner, &name, 11.0);
            let tile = Rect::from_min_size(pos2(card.left() + 28.0, banner.bottom() - 36.0), Vec2::splat(64.0));
            p.rect_filled(tile.expand(3.0), CornerRadius::same(16), theme::PANEL);
            theme::initial_tile(p, tile, &name, 14.0);
            let title = if failed.is_some() {
                "Could not connect"
            } else if ph == Phase::Joined {
                "You're in"
            } else {
                "Connecting"
            };
            p.text(pos2(tile.right() + 16.0, banner.bottom() + 2.0), Align2::LEFT_TOP, title, bold_font(22.0), TEXT);
            let job = name_job(row.as_ref().map_or(name.as_str(), |r| r.name.as_str()), 14.0, false, card.width() - 140.0, false);
            let g = ui.painter().layout_job(job);
            p.galley(pos2(tile.right() + 16.0, banner.bottom() + 34.0), g, TEXT);
            let steps = ["Asking the server", "Checking your pack", "Starting the game", "Joining the server"];
            let mut y = banner.bottom() + 92.0;
            for (i, s) in steps.iter().enumerate() {
                let at = pos2(card.left() + 40.0, y);
                let dot = Rect::from_center_size(at, Vec2::splat(26.0));
                let (state_col, label_col) = if failed.is_some() && i == reached {
                    p.circle_filled(at, 13.0, RED.gamma_multiply(0.2));
                    theme::icon(p, dot.shrink(6.0), Icon::Cross, RED);
                    (RED, TEXT)
                } else if i < reached || ph == Phase::Joined {
                    p.circle_filled(at, 13.0, GREEN.gamma_multiply(0.18));
                    theme::icon(p, dot.shrink(6.0), Icon::Check, GREEN);
                    (GREEN, TEXT)
                } else if i == reached && failed.is_none() {
                    p.circle_stroke(at, 12.0, Stroke::new(2.0, LINE));
                    let t = ui.input(|i| i.time) as f32;
                    let a0 = t * 5.0;
                    let arc: Vec<_> = (0..=16).map(|k| a0 + k as f32 / 16.0 * 4.2).map(|a| at + vec2(a.cos(), a.sin()) * 12.0).collect();
                    p.add(egui::Shape::line(arc, Stroke::new(2.5, PINK)));
                    (PINK, TEXT)
                } else {
                    p.circle_stroke(at, 12.0, Stroke::new(1.5, LINE));
                    (FAINT, FAINT)
                };
                let _ = state_col;
                p.text(pos2(at.x + 26.0, y), Align2::LEFT_CENTER, *s, font(15.0), label_col);
                let note = match i {
                    0 if reached == 0 && failed.is_none() => Some("waiting for its status".to_string()),
                    1 if reached >= 1 => Some(format!("protocol {}", self.ours())),
                    2 if reached == 2 => output_line.clone().or_else(|| Some("play.ps1 is starting the game".into())),
                    3 if reached == 3 => Some("the game joins once it has loaded".into()),
                    3 if ph == Phase::Joined => Some("joined".into()),
                    _ => None,
                };
                if let Some(n) = note {
                    let g = ui.painter().layout_job({
                        let mut j = LayoutJob::simple_singleline(n, font(12.5), DIM);
                        j.wrap = TextWrapping::truncate_at_width(card.right() - (at.x + 210.0) - 28.0);
                        j
                    });
                    p.galley(pos2(card.right() - 28.0 - g.size().x, y - g.size().y / 2.0), g, DIM);
                }
                y += 42.0;
            }
            let frac = if ph == Phase::Joined { 1.0 } else { (reached as f32 + if failed.is_some() { 0.0 } else { 0.5 }) / 4.0 };
            let bar = Rect::from_min_size(pos2(card.left() + 28.0, y - 6.0), vec2(card.width() - 56.0, 6.0));
            theme::progress(p, bar, frac);
            if let Some(why) = &failed {
                let g = ui.painter().layout(why.clone(), font(13.0), RED, card.width() - 56.0);
                p.galley(pos2(card.left() + 28.0, bar.bottom() + 12.0), g, RED);
            }
            let label = match (&ph, failed.is_some()) {
                (_, true) | (Phase::Joined, _) => "Close",
                (Phase::Server, _) => "Cancel",
                _ => "Hide",
            };
            let btn = Rect::from_min_size(pos2(card.center().x - 80.0, card.bottom() - 62.0), vec2(160.0, 40.0));
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(btn));
            let r = theme::ghost_button(&mut child, None, label, btn.size(), true);
            let r = if label == "Hide" { r.on_hover_text("The game keeps starting; this screen just goes away.") } else { r };
            if r.clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                cancel = true;
            }
        });
        if cancel {
            if ph == Phase::Server && self.pending.as_ref().is_some_and(|(k, _)| Some(k) == self.connect.as_ref().map(|c| &c.key)) {
                self.pending = None;
                self.message = Some(("cancelled".into(), AMBER));
            }
            self.connect = None;
        }
    }
}

/// A server name in its colours, cut to `width`.
fn name_job(name: &str, size: f32, strong: bool, width: f32, dim: bool) -> LayoutJob {
    let mut job = LayoutJob::default();
    let f = if strong { bold_font(size) } else { font(size) };
    for (t, c) in list::spans(name) {
        let col = c.map_or(TEXT, theme::name_colour);
        job.append(&t, 0.0, TextFormat { font_id: f.clone(), color: if dim { col.gamma_multiply(0.45) } else { col }, ..Default::default() });
    }
    job.wrap = TextWrapping::truncate_at_width(width.max(20.0));
    job
}

fn single(text: impl Into<String>, size: f32, col: Color32, width: f32) -> LayoutJob {
    let mut j = LayoutJob::simple_singleline(text.into(), font(size), col);
    j.wrap = TextWrapping::truncate_at_width(width.max(10.0));
    j
}

/// The rail, the top bar and the status bar.
impl App {
    fn rail(&mut self, ui: &mut egui::Ui) {
        let full = ui.max_rect();
        let p = ui.painter().clone();
        let logo = Rect::from_center_size(pos2(full.center().x, full.top() + 36.0), Vec2::splat(40.0));
        theme::logo(&p, logo);
        let mut y = full.top() + 84.0;
        let mut item = |ui: &mut egui::Ui, page: Page, y: f32| {
            let r = Rect::from_center_size(pos2(full.center().x, y + 27.0), vec2(64.0, 54.0));
            let resp = ui.interact(r, ui.scope_id().with(("rail", page.title())), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            let on = self.page == page;
            if on {
                p.rect_filled(r, CornerRadius::same(10), theme::CARD);
                p.rect_filled(Rect::from_min_size(pos2(full.left(), r.top() + 12.0), vec2(3.0, r.height() - 24.0)), CornerRadius::same(2), PINK);
            } else if resp.hovered() {
                p.rect_filled(r, CornerRadius::same(10), theme::CARD.gamma_multiply(0.6));
            }
            let col = if on { PINK } else if resp.hovered() { TEXT } else { DIM };
            theme::icon(&p, Rect::from_center_size(pos2(r.center().x, r.top() + 20.0), Vec2::splat(22.0)), if on && page == Page::Favourites { Icon::StarFilled } else { page.icon() }, col);
            p.text(pos2(r.center().x, r.bottom() - 11.0), Align2::CENTER_CENTER, page.title(), font(10.5), if on { TEXT } else { DIM });
            if resp.clicked() {
                self.set_page(page);
            }
        };
        for page in [Page::Home, Page::Servers, Page::Favourites, Page::History, Page::Saves] {
            item(ui, page, y);
            y += 62.0;
        }
        item(ui, Page::Settings, full.bottom() - 70.0);
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let full = ui.max_rect();
        let p = ui.painter().clone();
        p.line_segment([full.left_bottom(), full.right_bottom()], Stroke::new(1.0, LINE));
        let (title, sub) = match self.page {
            Page::Home => ("vimp".to_string(), "Play together".to_string()),
            pg => {
                let rows = self.page_rows();
                let up = rows.iter().filter(|r| r.up()).count();
                let players: u32 = rows.iter().filter(|r| r.up()).map(|r| u32::from(r.clients)).sum();
                (pg.title().to_string(), if pg.lists() { format!("{up} online · {players} players") } else { String::new() })
            }
        };
        let tr = p.text(pos2(full.left() + 24.0, full.center().y - if sub.is_empty() { 0.0 } else { 8.0 }), Align2::LEFT_CENTER, &title, bold_font(20.0), TEXT);
        if !sub.is_empty() {
            p.text(pos2(full.left() + 24.0, full.center().y + 12.0), Align2::LEFT_CENTER, &sub, font(12.0), DIM);
        }
        let _ = tr;
        // The search box.
        if self.page.lists() {
            let w = (full.width() * 0.36).clamp(240.0, 460.0);
            let r = Rect::from_center_size(pos2(full.left() + 210.0 + w / 2.0, full.center().y), vec2(w, 36.0));
            p.rect(r, CornerRadius::same(18), theme::CARD, Stroke::new(1.0, LINE), StrokeKind::Inside);
            theme::icon(&p, Rect::from_center_size(pos2(r.left() + 20.0, r.center().y), Vec2::splat(16.0)), Icon::Search, DIM);
            let edit = Rect::from_min_max(pos2(r.left() + 36.0, r.top() + 4.0), pos2(r.right() - 14.0, r.bottom() - 4.0));
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(edit).layout(egui::Layout::left_to_right(egui::Align::Center)));
            let te = egui::TextEdit::singleline(&mut self.settings.filters.search).hint_text("Search servers, tags, descriptions").frame(egui::Frame::NONE).font(font(14.0)).desired_width(edit.width());
            if child.add(te).changed() {
                // Search is not saved (filters are).
            }
        }
        // Right side: refresh, pack, name.
        let mut x = full.right() - 20.0;
        let name = clean_name(&self.settings.name);
        let mut right = |ui: &mut egui::Ui, w: f32, add: &mut dyn FnMut(&mut egui::Ui)| {
            let r = Rect::from_min_size(pos2(x - w, full.center().y - 15.0), vec2(w, 30.0));
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r).layout(egui::Layout::right_to_left(egui::Align::Center)));
            add(&mut child);
            x -= w + 10.0;
        };
        let name_w = p.layout_no_wrap(name.clone(), font(12.5), TEXT).size().x + 30.0;
        right(ui, name_w, &mut |ui| {
            theme::status_pill(ui, PINK, &name).on_hover_text("Your name in the game (Settings)");
        });
        let (dot, pack_text) = if self.demo.is_some() {
            (CYAN, "Demo".to_string())
        } else if let Some(p0) = self.pack.problems().first() {
            let _ = p0;
            (RED, "Pack needs attention".to_string())
        } else if self.upd.busy() {
            (AMBER, "Updating pack".to_string())
        } else {
            (GREEN, format!("Ready · protocol {}", self.pack.protocol()))
        };
        let pw = p.layout_no_wrap(pack_text.clone(), font(12.5), TEXT).size().x + 30.0;
        let mut go_home = false;
        right(ui, pw, &mut |ui| {
            let r = theme::status_pill(ui, dot, &pack_text);
            if ui.interact(r.rect, ui.scope_id().with("pack-pill"), Sense::click()).on_hover_text("Pack and updates (Home)").clicked() {
                go_home = true;
            }
        });
        if go_home {
            self.set_page(Page::Home);
        }
        if self.page.lists() {
            let waiting = self.browser.waiting();
            let mut clicked = false;
            right(ui, 34.0, &mut |ui| {
                if waiting {
                    ui.add(egui::Spinner::new().size(18.0).color(PINK));
                } else if theme::icon_button(ui, Icon::Refresh, 32.0, "Refresh").clicked() {
                    clicked = true;
                }
            });
            if clicked {
                self.refresh();
            }
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let full = ui.max_rect();
        let p = ui.painter().clone();
        p.line_segment([full.left_top(), full.right_top()], Stroke::new(1.0, LINE));
        let mut right_w = 0.0;
        let ver = format!("vimp {}{}", env!("CARGO_PKG_VERSION"), self.installed.as_ref().map(|v| format!(" · pack {v}")).unwrap_or_default());
        let vr = p.text(pos2(full.right() - 16.0, full.center().y), Align2::RIGHT_CENTER, &ver, font(11.5), FAINT);
        right_w += vr.width() + 24.0;
        if self.game.is_some() {
            let gr = p.text(pos2(vr.left() - 20.0, full.center().y), Align2::RIGHT_CENTER, "Game running", font(12.0), GREEN);
            p.circle_filled(pos2(gr.left() - 9.0, full.center().y), 3.5, GREEN);
            right_w += gr.width() + 36.0;
        }
        if let Some((m, c)) = &self.message {
            let g = p.layout_job(single(m.clone(), 12.5, *c, full.width() - right_w - 40.0));
            p.galley(pos2(full.left() + 16.0, full.center().y - g.size().y / 2.0), g, *c);
        }
    }
}

/// The server list pages.
impl App {
    fn list_page(&mut self, ui: &mut egui::Ui) {
        ui.add_space(14.0);
        if self.page == Page::Servers {
            self.source_tabs(ui);
            ui.add_space(10.0);
        }
        self.filter_chips(ui);
        ui.add_space(10.0);
        let rows = self.visible_rows();
        let total = self.page_rows().len();
        let w = ui.available_width();
        let (hr, _) = ui.allocate_exact_size(vec2(w, 26.0), Sense::hover());
        let cols = Cols::of(hr);
        let p = ui.painter();
        let hc = FAINT;
        p.text(pos2(cols.name_left, hr.center().y), Align2::LEFT_CENTER, format!("SERVER  ·  {}{}", rows.len(), if rows.len() == total { String::new() } else { format!(" of {total}") }), bold_font(11.0), hc);
        p.text(pos2(cols.players.center().x, hr.center().y), Align2::CENTER_CENTER, "PLAYERS", bold_font(11.0), hc);
        p.text(pos2(cols.ping.center().x, hr.center().y), Align2::CENTER_CENTER, "PING", bold_font(11.0), hc);
        theme::icon(p, Rect::from_center_size(pos2(cols.lock_x, hr.center().y), Vec2::splat(12.0)), Icon::Lock, hc);
        theme::icon(p, Rect::from_center_size(pos2(cols.star_x, hr.center().y), Vec2::splat(13.0)), Icon::Star, hc);
        p.line_segment([pos2(hr.left(), hr.bottom()), pos2(hr.right(), hr.bottom())], Stroke::new(1.0, LINE));
        if rows.is_empty() {
            self.empty_state(ui, total);
            return;
        }
        let mut join = None;
        let mut select = None;
        let mut fav = None;
        let ours = self.ours();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for r in &rows {
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let sel = self.selected.as_deref() == Some(r.key.as_str());
                let star = Rect::from_center_size(pos2(Cols::of(rect).star_x, rect.center().y), Vec2::splat(26.0));
                let star_resp = ui.interact(star, ui.scope_id().with(("star", &r.key)), Sense::click()).on_hover_text(if r.favourite { "Remove from favourites" } else { "Add to favourites" });
                paint_row(ui, rect, r, sel, resp.hovered() || star_resp.hovered(), star_resp.hovered(), ours);
                if star_resp.clicked() {
                    fav = Some(r.key.clone());
                } else if resp.double_clicked() {
                    join = Some(r.key.clone());
                } else if resp.clicked() {
                    select = Some(r.key.clone());
                }
                resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            }
            ui.add_space(20.0);
        });
        if let Some(k) = fav {
            self.toggle_favourite(&k);
        }
        if let Some(k) = select {
            self.selected = Some(k);
        }
        if let Some(k) = join {
            self.selected = Some(k.clone());
            self.connect_to(&k);
        }
    }

    fn empty_state(&mut self, ui: &mut egui::Ui, total: usize) {
        ui.add_space(60.0);
        ui.vertical_centered(|ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(48.0), Sense::hover());
            theme::icon(ui.painter(), r, if self.page == Page::Favourites { Icon::Star } else { Icon::Servers }, FAINT);
            ui.add_space(10.0);
            let (head, body) = if total > 0 {
                ("No server matches", "Clear the search or turn a filter off.".to_string())
            } else {
                match (self.page, self.source) {
                    (Page::Favourites, _) => ("No favourites yet", "Press the star on a server to keep it here.".into()),
                    (Page::History, _) => ("Nothing played yet", "Servers you join show up here.".into()),
                    (_, Source::Lan) => ("No servers on your network", "A game that hosts (F7 > Host, or Host on Home) shows up here.".into()),
                    _ if !self.settings.show_public || self.rendezvous().trim().is_empty() => (
                        "Internet servers are off",
                        "The internet list comes from a rendezvous service: set one in Settings and turn on the public list.".into(),
                    ),
                    _ => ("No servers listed right now", "Refresh in a moment, or host your own.".into()),
                }
            };
            ui.label(RichText::new(head).font(bold_font(17.0)).color(TEXT));
            ui.add_space(4.0);
            ui.label(RichText::new(body).color(DIM));
            if total == 0 && self.page == Page::Servers && self.source != Source::Lan && !self.settings.show_public {
                ui.add_space(12.0);
                if theme::ghost_button(ui, Some((Icon::Globe, CYAN)), "Show internet servers", vec2(220.0, 36.0), true).clicked() {
                    self.settings.show_public = true;
                    self.changed();
                    if self.rendezvous().trim().is_empty() {
                        self.set_page(Page::Settings);
                    } else {
                        self.refresh();
                    }
                }
            }
        });
    }

    fn source_tabs(&mut self, ui: &mut egui::Ui) {
        let all = self.all_rows();
        let n = |f: &dyn Fn(&Row) -> bool| all.iter().filter(|r| f(r)).count();
        let tabs = [(Source::All, Icon::Servers, "All", all.len()), (Source::Internet, Icon::Globe, "Internet", n(&|r| r.public)), (Source::Lan, Icon::Lan, "LAN", n(&|r| r.lan))];
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::hover());
        let p = ui.painter().clone();
        p.line_segment([bar.left_bottom(), bar.right_bottom()], Stroke::new(1.0, LINE));
        let mut x = bar.left();
        for (src, ic, label, count) in tabs {
            let text = format!("{label}  {count}");
            let tw = p.layout_no_wrap(text.clone(), bold_font(14.0), TEXT).size().x;
            let r = Rect::from_min_size(pos2(x, bar.top()), vec2(tw + 46.0, bar.height()));
            let resp = ui.interact(r, ui.scope_id().with(("src", label)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            let on = self.source == src;
            let col = if on { TEXT } else if resp.hovered() { theme::mix(DIM, TEXT, 0.5) } else { DIM };
            theme::icon(&p, Rect::from_center_size(pos2(r.left() + 16.0, r.center().y - 2.0), Vec2::splat(16.0)), ic, if on { PINK } else { col });
            p.text(pos2(r.left() + 32.0, r.center().y - 2.0), Align2::LEFT_CENTER, &text, bold_font(14.0), col);
            if on {
                p.rect_filled(Rect::from_min_max(pos2(r.left() + 6.0, bar.bottom() - 3.0), pos2(r.right() - 6.0, bar.bottom())), CornerRadius::same(2), PINK);
            }
            if resp.clicked() && !on {
                self.source = src;
                self.remember_tab();
                if src != Source::Lan && self.demo.is_none() {
                    self.refresh();
                }
            }
            x = r.right() + 8.0;
        }
    }

    fn filter_chips(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        // One row when there is room, else the sort goes under the filters.
        let narrow = ui.available_width() < 780.0;
        let f = &mut self.settings.filters;
        let mut filters = |ui: &mut egui::Ui| {
            for (on, label) in [(&mut f.hide_full, "Hide full"), (&mut f.hide_empty, "Hide empty"), (&mut f.hide_password, "Hide locked"), (&mut f.same_protocol, "Same protocol")] {
                if theme::chip(ui, label, *on).clicked() {
                    *on = !*on;
                    changed = true;
                }
            }
        };
        let row = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                filters(ui);
            })
            .response
            .rect;
        let sorts = |ui: &mut egui::Ui, sort: &mut SortBy, changed: &mut bool, order: &[SortBy]| {
            for &s in order {
                let label = match s {
                    SortBy::Players => "Players",
                    SortBy::Ping => "Ping",
                    SortBy::Name => "Name",
                };
                if theme::chip(ui, label, *sort == s).clicked() && *sort != s {
                    *sort = s;
                    *changed = true;
                }
            }
        };
        let sort = &mut self.settings.filters.sort;
        if narrow {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(RichText::new("Sort").color(FAINT).size(12.5));
                sorts(ui, sort, &mut changed, &[SortBy::Players, SortBy::Ping, SortBy::Name]);
            });
        } else {
            // On the right of the filters' row.
            let right = ui.max_rect().right();
            let r = Rect::from_min_max(pos2(right - 320.0, row.top()), pos2(right, row.bottom()));
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r).layout(egui::Layout::right_to_left(egui::Align::Center)));
            child.spacing_mut().item_spacing.x = 8.0;
            sorts(&mut child, sort, &mut changed, &[SortBy::Name, SortBy::Ping, SortBy::Players]);
            child.label(RichText::new("Sort").color(FAINT).size(12.5));
        }
        if changed {
            self.changed();
        }
    }
}

/// Where the list's columns are in a row of `r`.
struct Cols {
    tile: Rect,
    name_left: f32,
    name_right: f32,
    players: Rect,
    ping: Rect,
    lock_x: f32,
    star_x: f32,
}

impl Cols {
    fn of(r: Rect) -> Self {
        let right = r.right() - 14.0;
        let star_x = right - 14.0;
        let lock_x = star_x - 38.0;
        let ping = Rect::from_min_max(pos2(lock_x - 26.0 - 96.0, r.top()), pos2(lock_x - 26.0, r.bottom()));
        let players = Rect::from_min_max(pos2(ping.left() - 110.0, r.top()), pos2(ping.left() - 10.0, r.bottom()));
        let tile = Rect::from_center_size(pos2(r.left() + 34.0, r.center().y), Vec2::splat(38.0));
        Cols { tile, name_left: tile.right() + 14.0, name_right: players.left() - 16.0, players, ping, lock_x, star_x }
    }
}

fn paint_row(ui: &egui::Ui, rect: Rect, r: &Row, selected: bool, hovered: bool, star_hover: bool, ours: u16) {
    let p = ui.painter();
    let c = Cols::of(rect);
    let inner = rect.shrink2(vec2(2.0, 3.0));
    if selected {
        p.rect_filled(inner, CornerRadius::same(10), theme::ROW_SEL);
        p.rect_filled(Rect::from_min_size(pos2(inner.left(), inner.top() + 10.0), vec2(3.0, inner.height() - 20.0)), CornerRadius::same(2), PINK);
    } else if hovered {
        p.rect_filled(inner, CornerRadius::same(10), theme::ROW_HOVER);
    }
    let up = r.up();
    let mismatch = matches!(r.verdict(ours), Verdict::Mismatch { .. });
    theme::initial_tile(p, c.tile, &r.title(), 9.0);
    if !up {
        p.rect_filled(c.tile, CornerRadius::same(9), Color32::from_black_alpha(150));
    }
    // Name and, under it, tags and the description (or why it does not answer).
    let width = c.name_right - c.name_left;
    let shown_name = if list::plain(&r.name).trim().is_empty() { r.key.clone() } else { r.name.clone() };
    let g = p.layout_job(name_job(&shown_name, 15.0, true, width, !up || mismatch));
    let top = rect.center().y - 18.0;
    p.galley(pos2(c.name_left, top), g, TEXT);
    let y2 = rect.center().y + 10.0;
    let mut x = c.name_left;
    if mismatch
        && let Verdict::Mismatch { server, .. } = r.verdict(ours)
    {
        x += theme::tag_pill(p, pos2(x, y2), &format!("protocol {server}"), 11.0).max(0.0) + 6.0;
        let _ = server;
    }
    if r.lan {
        x += theme::tag_pill(p, pos2(x, y2), "LAN", 11.0) + 6.0;
    }
    for t in r.tags.iter().take(3) {
        if x > c.name_right - 60.0 {
            break;
        }
        x += theme::tag_pill(p, pos2(x, y2), t, 11.0) + 6.0;
    }
    let second = match &r.state {
        Some(list::State::NoAnswer(w)) => w.clone(),
        Some(list::State::NotAsked) => "room code: set a rendezvous service to ask it".into(),
        Some(list::State::Asking) if !up => "asking...".into(),
        _ if !r.description.is_empty() => r.description.clone(),
        _ => r.address.clone(),
    };
    if x < c.name_right - 30.0 {
        let g = p.layout_job(single(second, 12.5, DIM, c.name_right - x - 4.0));
        p.galley(pos2(x + 2.0, y2 - g.size().y / 2.0), g, DIM);
    }
    // Players.
    if up {
        let txt = format!("{} / {}", r.clients, r.max_clients);
        let col = if r.full() { AMBER } else if r.clients == 0 { DIM } else { TEXT };
        p.text(pos2(c.players.center().x, rect.center().y - 6.0), Align2::CENTER_CENTER, txt, bold_font(14.0), col);
        let bar = Rect::from_center_size(pos2(c.players.center().x, rect.center().y + 12.0), vec2(64.0, 4.0));
        p.rect_filled(bar, CornerRadius::same(2), LINE);
        let f = if r.max_clients > 0 { f32::from(r.clients) / f32::from(r.max_clients) } else { 0.0 };
        if f > 0.0 {
            p.rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * f.min(1.0), bar.height())), CornerRadius::same(2), if r.full() { AMBER } else { CYAN });
        }
    } else {
        p.text(c.players.center(), Align2::CENTER_CENTER, "-", font(14.0), FAINT);
    }
    // Ping.
    let bars = list::ping_bars(if up { r.ping_ms } else { None });
    let br = Rect::from_min_size(pos2(c.ping.left() + 14.0, rect.center().y - 7.0), vec2(20.0, 14.0));
    theme::ping_bars(p, br, bars);
    let ping_txt = match (up, r.ping_ms) {
        (true, Some(ms)) => format!("{ms} ms"),
        _ => "-".into(),
    };
    p.text(pos2(br.right() + 10.0, rect.center().y), Align2::LEFT_CENTER, ping_txt, font(13.0), if up { TEXT } else { FAINT });
    // Lock and star.
    if r.password == Some(true) {
        theme::icon(p, Rect::from_center_size(pos2(c.lock_x, rect.center().y), Vec2::splat(15.0)), Icon::Lock, AMBER);
    }
    let sc = pos2(c.star_x, rect.center().y);
    if r.favourite {
        theme::star(p, sc, 8.5, true, theme::AMBER, 1.5);
    } else if hovered {
        theme::star(p, sc, 8.5, false, if star_hover { TEXT } else { FAINT }, 1.5);
    }
}

/// The detail panel.
impl App {
    fn detail(&mut self, ui: &mut egui::Ui) {
        let row = self.selected.clone().and_then(|k| self.row(&k));
        match row {
            Some(r) => self.server_detail(ui, &r),
            None => {
                ui.add_space(18.0);
                egui::Frame::new().inner_margin(egui::Margin::symmetric(18, 0)).show(ui, |ui| {
                    theme::section(ui, "Direct connect");
                    ui.add_space(6.0);
                    self.direct_connect(ui);
                    ui.add_space(18.0);
                    theme::section(ui, "Host");
                    ui.add_space(6.0);
                    self.host_card(ui);
                    ui.add_space(18.0);
                    ui.label(RichText::new("Select a server to see who is playing, its mods and more.").color(DIM));
                });
            }
        }
    }

    fn server_detail(&mut self, ui: &mut egui::Ui, r: &Row) {
        let w = ui.available_width();
        let (banner, _) = ui.allocate_exact_size(vec2(w, 150.0), Sense::hover());
        let p = ui.painter().clone();
        theme::drawn_banner(&p.with_clip_rect(banner), banner, &r.title(), 0.0);
        let tile = Rect::from_min_size(pos2(banner.left() + 18.0, banner.bottom() - 44.0), Vec2::splat(72.0));
        p.rect_filled(tile.expand(3.0), CornerRadius::same(17), PANEL);
        theme::initial_tile(&p, tile, &r.title(), 14.0);
        if r.public {
            let txt = "INTERNET";
            let g = p.layout_no_wrap(txt.into(), bold_font(10.5), Color32::WHITE);
            let pr = Rect::from_min_size(pos2(banner.right() - 16.0 - g.size().x - 14.0, banner.top() + 14.0), g.size() + vec2(14.0, 6.0));
            p.rect_filled(pr, CornerRadius::same(4), Color32::from_black_alpha(120));
            p.galley(pr.min + vec2(7.0, 3.0), g, Color32::WHITE);
        }
        ui.add_space(36.0);
        egui::ScrollArea::vertical().id_salt("detail").auto_shrink([false, false]).show(ui, |ui| {
            egui::Frame::new().inner_margin(egui::Margin { left: 18, right: 18, top: 0, bottom: 18 }).show(ui, |ui| {
                let w = ui.available_width();
                let mut job = name_job(if list::plain(&r.name).trim().is_empty() { &r.key } else { &r.name }, 19.0, true, w, false);
                job.wrap = TextWrapping::wrap_at_width(w);
                ui.label(job);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&r.address).monospace().color(DIM).size(12.0));
                    if ui.small_button("Copy").on_hover_text("Copy the address or room code").clicked() {
                        ui.ctx().copy_text(r.key.clone());
                    }
                });
                ui.add_space(10.0);
                // Stats.
                let up = r.up();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let bw = (ui.available_width() - 16.0) / 3.0;
                    stat(ui, bw, "PLAYERS", &if up { format!("{} / {}", r.clients, r.max_clients) } else { "-".into() }, if r.full() { AMBER } else { TEXT });
                    stat(ui, bw, "PING", &match (up, r.ping_ms) {
                        (true, Some(ms)) => format!("{ms} ms"),
                        _ => "-".into(),
                    }, TEXT);
                    stat(ui, bw, "MODE", if r.gametype.is_empty() { "-" } else { &r.gametype }, TEXT);
                });
                ui.add_space(12.0);
                let v = r.verdict(self.ours());
                let blocked = self.blocked();
                let can = blocked.is_none() && !matches!(v, Verdict::Mismatch { .. });
                if r.password == Some(true) {
                    ui.add(egui::TextEdit::singleline(&mut self.password).password(true).hint_text("Server password").desired_width(f32::INFINITY).margin(vec2(10.0, 8.0)));
                    ui.add_space(8.0);
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let resp = theme::accent_button(ui, "Connect", vec2(ui.available_width() - 56.0, 46.0), can);
                    let resp = match (&blocked, v) {
                        (Some(b), _) => resp.on_hover_text(b.clone()),
                        (None, Verdict::Mismatch { .. }) => resp.on_hover_text("protocol mismatch"),
                        _ => resp,
                    };
                    if resp.clicked() && can {
                        self.connect_to(&r.key);
                    }
                    let (fr, fresp) = ui.allocate_exact_size(vec2(48.0, 46.0), Sense::click());
                    let hov = fresp.hovered();
                    ui.painter().rect(fr, CornerRadius::same(8), if hov { theme::CARD_HI } else { CARD }, Stroke::new(1.0, if r.favourite { AMBER } else { LINE }), StrokeKind::Inside);
                    theme::star(ui.painter(), fr.center(), 10.0, r.favourite, if r.favourite { AMBER } else if hov { TEXT } else { DIM }, 1.8);
                    if fresp.on_hover_text(if r.favourite { "Remove from favourites" } else { "Favourite" }).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        self.toggle_favourite(&r.key);
                    }
                });
                if let Verdict::Mismatch { server, ours } = v {
                    ui.add_space(6.0);
                    ui.label(RichText::new(update::mismatch_advice(server, ours, self.latest_protocol())).color(RED).size(12.5));
                }
                if !r.description.is_empty() {
                    ui.add_space(14.0);
                    theme::section(ui, "About");
                    ui.label(RichText::new(&r.description).color(theme::mix(DIM, TEXT, 0.5)));
                }
                if !r.tags.is_empty() {
                    ui.add_space(12.0);
                    theme::section(ui, "Tags");
                    pills(ui, &r.tags, 12.0);
                }
                ui.add_space(14.0);
                let more = usize::from(r.clients).saturating_sub(r.players.len());
                theme::section(ui, &format!("Players  {}", if up { r.clients.to_string() } else { "-".into() }));
                if r.players.is_empty() {
                    ui.label(RichText::new(if !up { "Not answering." } else if r.clients == 0 { "Nobody is playing right now." } else { "This server does not list its players." }).color(FAINT));
                } else {
                    ui.add_space(4.0);
                    egui::Grid::new("players").num_columns(2).spacing([10.0, 4.0]).min_col_width((ui.available_width() - 10.0) / 2.0).show(ui, |ui| {
                        for (i, n) in r.players.iter().enumerate() {
                            ui.horizontal(|ui| {
                                let (d, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                                ui.painter().circle_filled(d.center(), 3.5, theme::hue_of(n));
                                ui.label(RichText::new(n).color(TEXT));
                            });
                            if i % 2 == 1 {
                                ui.end_row();
                            }
                        }
                    });
                    if more > 0 {
                        ui.label(RichText::new(format!("and {more} more")).color(FAINT).size(12.0));
                    }
                }
                if !r.mods.is_empty() {
                    ui.add_space(14.0);
                    theme::section(ui, &format!("Mods  {}", r.mods.len()));
                    pills(ui, &r.mods, 11.5);
                }
                ui.add_space(14.0);
                theme::section(ui, "Server");
                let info = [
                    ("Protocol", r.protocol.map_or("unknown".into(), |p| if p == self.ours() { format!("{p} (yours)") } else { format!("{p} (yours {})", self.ours()) })),
                    ("Build", if r.version.is_empty() { "unknown".into() } else { format!("vimp {}", r.version) }),
                    ("Password", match r.password {
                        Some(true) => "yes".into(),
                        Some(false) => "no".into(),
                        None => "unknown".into(),
                    }),
                    ("Found", [r.public.then_some("internet list"), r.lan.then_some("LAN"), r.favourite.then_some("favourite")].into_iter().flatten().collect::<Vec<_>>().join(", ")),
                ];
                egui::Grid::new("srvinfo").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                    for (k, v) in info {
                        if v.is_empty() {
                            continue;
                        }
                        ui.label(RichText::new(k).color(FAINT));
                        ui.label(RichText::new(v).color(TEXT));
                        ui.end_row();
                    }
                });
            });
        });
    }

    fn direct_connect(&mut self, ui: &mut egui::Ui) {
        let w = ui.available_width();
        let r = ui.add(egui::TextEdit::singleline(&mut self.direct).hint_text("ip:port, address code or room code").desired_width(w).margin(vec2(10.0, 8.0)));
        ui.add(egui::TextEdit::singleline(&mut self.password).password(true).hint_text("Password (if it has one)").desired_width(w).margin(vec2(10.0, 8.0)));
        let typed = self.direct.trim().to_string();
        let valid = !typed.is_empty() && (self.demo.is_some() || key_of(&typed, self.settings.port).is_some());
        if !typed.is_empty() && !valid {
            ui.label(RichText::new("not an address or code").color(AMBER).size(12.0));
        }
        if r.changed()
            && self.demo.is_none()
            && let Some(k) = key_of(&typed, self.settings.port)
        {
            self.browser.ensure(&k);
            self.browser.ask(&k, resolve(&self.rendezvous()), Instant::now());
        }
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let blocked = self.blocked();
        let go = theme::accent_button(ui, "Connect", vec2(w, 40.0), blocked.is_none() && valid);
        let go = match &blocked {
            Some(b) => go.on_hover_text(b.clone()),
            None => go,
        };
        if (go.clicked() || (enter && blocked.is_none())) && valid {
            self.connect_to(&typed);
        }
    }

    fn host_card(&mut self, ui: &mut egui::Ui) {
        let w = ui.available_width();
        let blocked = self.blocked();
        ui.label(RichText::new(format!("Start the game hosting on UDP {}. Friends join with your code (F7 in game).", self.settings.port)).color(DIM).size(12.5));
        ui.add_space(4.0);
        let r = theme::ghost_button(ui, Some((Icon::Host, PINK)), "Host a server", vec2(w, 38.0), blocked.is_none());
        let r = match &blocked {
            Some(b) => r.on_hover_text(b.clone()),
            None => r.on_hover_text(format!("Others need UDP {} open, or a room code through the rendezvous service.", self.settings.port)),
        };
        if r.clicked() {
            self.host();
        }
    }
}

fn stat(ui: &mut egui::Ui, w: f32, label: &str, value: &str, col: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(w, 54.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(8), CARD);
    p.text(pos2(r.left() + 12.0, r.top() + 15.0), Align2::LEFT_CENTER, label, bold_font(10.5), FAINT);
    let g = p.layout_job(single(value.to_string(), 15.0, col, r.width() - 20.0));
    p.galley(pos2(r.left() + 12.0, r.bottom() - 12.0 - g.size().y), g, col);
}

fn pills(ui: &mut egui::Ui, items: &[String], size: f32) {
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for t in items {
            let g = ui.painter().layout_no_wrap(t.clone(), font(size), TEXT);
            let (r, _) = ui.allocate_exact_size(g.size() + vec2(14.0, 6.0), Sense::hover());
            theme::tag_pill(ui.painter(), pos2(r.left(), r.center().y), t, size);
        }
    });
}

/// Home, Saves and Settings.
impl App {
    fn home(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(18.0);
            let w = ui.available_width();
            let (hero, _) = ui.allocate_exact_size(vec2(w, 210.0), Sense::hover());
            let p = ui.painter().clone();
            let clip = p.with_clip_rect(hero);
            theme::rounded_gradient(&clip, hero, 16.0, theme::mix(PINK, theme::BG, 0.25), theme::mix(theme::VIOLET, theme::BG, 0.55));
            theme::sun(&clip, pos2(hero.right() - 190.0, hero.bottom() + 40.0), 150.0, theme::mix(theme::VIOLET, theme::BG, 0.5));
            theme::logo(&p, Rect::from_min_size(hero.min + vec2(32.0, 36.0), Vec2::splat(64.0)));
            theme::wordmark(&p, hero.min + vec2(112.0, 68.0), 44.0);
            p.text(hero.min + vec2(34.0, 124.0), Align2::LEFT_CENTER, "Play together. Find a server, or host your own.", font(17.0), Color32::WHITE);
            let rows = self.all_rows();
            let up = rows.iter().filter(|r| r.up()).count();
            let players: u32 = rows.iter().filter(|r| r.up()).map(|r| u32::from(r.clients)).sum();
            p.text(hero.min + vec2(34.0, 152.0), Align2::LEFT_CENTER, format!("{up} servers online  ·  {players} players"), font(13.5), Color32::from_white_alpha(200));
            let br = Rect::from_min_size(pos2(hero.right() - 210.0, hero.top() + 32.0), vec2(180.0, 44.0));
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(br));
            if theme::accent_button(&mut child, "Browse servers", br.size(), true).clicked() {
                self.set_page(Page::Servers);
            }
            ui.add_space(18.0);
            let col_w = (w - 2.0 * 14.0) / 3.0;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                ui.allocate_ui_with_layout(vec2(col_w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                    theme::card(ui, |ui| {
                        ui.set_width(col_w - 32.0);
                        theme::section(ui, "Direct connect");
                        ui.add_space(6.0);
                        self.direct_connect(ui);
                        ui.add_space(14.0);
                        theme::section(ui, "Host");
                        ui.add_space(4.0);
                        self.host_card(ui);
                    });
                });
                ui.allocate_ui_with_layout(vec2(col_w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                    theme::card(ui, |ui| {
                        ui.set_width(col_w - 32.0);
                        self.pack_card(ui);
                    });
                });
                ui.allocate_ui_with_layout(vec2(col_w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                    theme::card(ui, |ui| {
                        ui.set_width(col_w - 32.0);
                        self.game_card(ui);
                    });
                });
            });
            ui.add_space(18.0);
            let recent: Vec<Row> = self.settings.recent.iter().filter_map(|s| self.row(if self.demo.is_some() { &s.target } else { &s.target })).take(4).collect();
            if !recent.is_empty() {
                theme::section(ui, "Jump back in");
                ui.add_space(6.0);
                let cw = (w - 3.0 * 12.0) / 4.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    for r in recent {
                        let (cr, resp) = ui.allocate_exact_size(vec2(cw, 76.0), Sense::click());
                        let p = ui.painter();
                        p.rect(cr, CornerRadius::same(10), if resp.hovered() { theme::CARD_HI } else { CARD }, Stroke::new(1.0, LINE), StrokeKind::Inside);
                        let t = Rect::from_min_size(cr.min + vec2(14.0, 16.0), Vec2::splat(44.0));
                        theme::initial_tile(p, t, &r.title(), 10.0);
                        let g = p.layout_job(name_job(&r.name, 14.0, true, cr.right() - t.right() - 26.0, !r.up()));
                        p.galley(pos2(t.right() + 12.0, cr.top() + 18.0), g, TEXT);
                        let sub = if r.up() { format!("{} / {} players", r.clients, r.max_clients) } else { "not answering".into() };
                        p.text(pos2(t.right() + 12.0, cr.top() + 50.0), Align2::LEFT_CENTER, sub, font(12.5), DIM);
                        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            self.selected = Some(r.key.clone());
                            self.set_page(Page::History);
                        }
                    }
                });
            }
        });
    }

    fn pack_card(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "Your pack");
        ui.add_space(6.0);
        if self.demo.is_some() {
            ui.label(RichText::new("Demo mode").color(CYAN).strong());
            ui.label(RichText::new(format!("protocol {}", self.ours())).color(DIM).size(12.5));
            return;
        }
        let problems = self.pack.problems();
        if problems.is_empty() {
            ui.horizontal(|ui| {
                let (d, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                ui.painter().circle_filled(d.center(), 4.5, GREEN);
                ui.label(RichText::new("Ready").color(GREEN).font(bold_font(15.0)));
            });
            ui.label(RichText::new(format!("protocol {}{}", self.pack.protocol(), if self.pack.protocol.is_none() { " (assumed)" } else { "" })).color(DIM).size(12.5));
        }
        for p in problems {
            ui.label(RichText::new(p).color(RED));
        }
        for n in self.pack.notes() {
            ui.label(RichText::new(n).color(AMBER).size(12.0));
        }
        ui.label(RichText::new(self.pack.dir.display().to_string()).color(FAINT).size(11.5));
        ui.add_space(8.0);
        self.updates_ui(ui);
    }

    fn game_card(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "Game");
        ui.add_space(6.0);
        if let Some(g) = &self.game {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().color(GREEN));
                ui.label(RichText::new("Running").color(GREEN).font(bold_font(15.0)));
            });
            if let Some(l) = g.output.last() {
                ui.label(RichText::new(l.clone()).color(DIM).size(12.0));
            }
        } else if let Some(o) = &self.outcome {
            ui.label(RichText::new(o.summary()).color(if o.ok() { GREEN } else { RED }));
            if let Some(log) = o.log.clone()
                && ui.button("Show the log").clicked()
            {
                // Explorer with the file selected; nothing else is started.
                let _ = std::process::Command::new("explorer.exe").arg(format!("/select,{}", log.display())).spawn();
            }
        } else {
            ui.label(RichText::new("Not running").color(DIM));
            ui.label(RichText::new("Connect to a server or host one: the launcher starts the game for you.").color(FAINT).size(12.5));
        }
        let has_output = self.game.as_ref().is_some_and(|g| !g.output.is_empty()) || self.outcome.as_ref().is_some_and(|o| !o.tail.is_empty());
        if has_output {
            ui.checkbox(&mut self.show_output, "Show the start script's output");
        }
        if self.show_output {
            let lines: Vec<String> = match (&self.game, &self.outcome) {
                (Some(g), _) => g.output.iter().rev().take(25).rev().cloned().collect(),
                (None, Some(o)) => o.tail.clone(),
                _ => Vec::new(),
            };
            egui::ScrollArea::vertical().id_salt("output").max_height(220.0).stick_to_bottom(true).show(ui, |ui| {
                for l in lines {
                    ui.small(RichText::new(l).monospace());
                }
            });
        }
    }

    fn updates_ui(&mut self, ui: &mut egui::Ui) {
        if let Some(v) = &self.installed {
            ui.label(RichText::new(format!("pack version {v}")).color(DIM).size(12.5));
        }
        match self.upd.clone() {
            Upd::Off(why) => {
                ui.label(RichText::new(why).color(FAINT).size(12.0));
            }
            Upd::Checking(line, f) => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().color(PINK));
                    ui.label(RichText::new(line).size(12.5));
                });
                if f > 0.0 {
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
                    theme::progress(ui.painter(), r, f);
                }
                if let Some((v, _)) = &self.latest
                    && !self.upd_changes.is_empty()
                {
                    ui.small(format!("updating to {v}:"));
                    for l in &self.upd_changes {
                        ui.small(format!("  {l}"));
                    }
                }
            }
            Upd::UpToDate => {
                ui.label(RichText::new("up to date").color(GREEN).size(12.5));
            }
            Upd::Updated(a) => {
                ui.label(RichText::new(format!("updated {} -> {}", a.from.as_deref().unwrap_or("?"), a.to)).color(GREEN));
                for l in &a.lines {
                    ui.small(format!("  {l}"));
                }
                ui.small(format!("downloaded {}{}", vimp_launcher::manifest::size_text(a.downloaded), a.protocol.map_or(String::new(), |p| format!(", protocol {p}"))));
            }
            Upd::Failed(e) => {
                ui.label(RichText::new(format!("update failed: {e}")).color(RED).size(12.5));
                ui.small("The pack was left as it was.");
            }
        }
        if let Some((v, Some(p))) = &self.latest
            && *p != self.pack.protocol()
            && !self.upd.busy()
        {
            ui.label(RichText::new(format!("the newest pack ({v}) speaks protocol {p}; this one speaks {}", self.pack.protocol())).color(AMBER).size(12.0));
        }
        let can = !self.upd.busy() && self.game.is_none() && self.restart_from.is_none() && self.demo.is_none();
        ui.add_space(4.0);
        let r = theme::ghost_button(ui, Some((Icon::Refresh, CYAN)), "Check for updates", vec2(ui.available_width(), 34.0), can);
        let r = if self.game.is_some() { r.on_hover_text("close the game first") } else { r };
        if r.clicked() && can {
            self.check_updates(false);
        }
    }

    fn saves_page(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(18.0);
            ui.set_max_width(760.0);
            theme::card(ui, |ui| {
                ui.set_width(ui.available_width());
                self.saves_ui(ui);
            });
        });
    }

    fn settings_page(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(18.0);
            ui.set_max_width(820.0);
            let field_w = 420.0;
            theme::card(ui, |ui| {
                ui.set_width(ui.available_width());
                theme::section(ui, "Player");
                ui.add_space(6.0);
                egui::Grid::new("s-player").num_columns(2).spacing([24.0, 10.0]).min_col_width(150.0).show(ui, |ui| {
                    ui.label("Your name");
                    changed |= ui.add(egui::TextEdit::singleline(&mut self.settings.name).desired_width(240.0)).changed();
                    ui.end_row();
                });
            });
            ui.add_space(12.0);
            theme::card(ui, |ui| {
                ui.set_width(ui.available_width());
                theme::section(ui, "Game and pack");
                ui.add_space(6.0);
                egui::Grid::new("s-game").num_columns(2).spacing([24.0, 10.0]).min_col_width(150.0).show(ui, |ui| {
                    ui.label("Pack folder");
                    ui.vertical(|ui| {
                        changed |= ui.add(egui::TextEdit::singleline(&mut self.settings.pack_dir).hint_text(self.exe_dir.display().to_string()).desired_width(field_w)).changed();
                        ui.label(RichText::new("The folder with play.bat and play.ps1. Empty: the launcher's own folder.").color(FAINT).size(12.0));
                    });
                    ui.end_row();
                    ui.label("Game folder");
                    ui.vertical(|ui| {
                        let hint = if self.pack.game_dir.as_os_str().is_empty() { "the folder with game_scarlett_master.exe".to_string() } else { self.pack.game_dir.display().to_string() };
                        changed |= ui.add(egui::TextEdit::singleline(&mut self.settings.game_dir).hint_text(hint).desired_width(field_w)).changed();
                        ui.label(RichText::new("Empty: the folder play.bat remembered (game-dir.txt).").color(FAINT).size(12.0));
                    });
                    ui.end_row();
                    ui.label("Console profile");
                    let before = self.settings.console;
                    egui::ComboBox::from_id_salt("console").selected_text(self.settings.console.arg()).show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.settings.console, Console::SeriesX, "series-x (default)");
                        ui.selectable_value(&mut self.settings.console, Console::SeriesS, "series-s (1080p, lighter)");
                    });
                    changed |= before != self.settings.console;
                    ui.end_row();
                    ui.label("Keep RAM (GB)");
                    changed |= ui.add(egui::DragValue::new(&mut self.settings.keep_ram_gb).range(0..=KEEP_RAM_MAX)).on_hover_text("0: no RAM floor (PCs with 16 GB)").changed();
                    ui.end_row();
                    ui.label("Shared world");
                    changed |= ui.checkbox(&mut self.settings.run_world, "this PC runs the shared peds and traffic (-RunWorld)").changed();
                    ui.end_row();
                });
            });
            ui.add_space(12.0);
            theme::card(ui, |ui| {
                ui.set_width(ui.available_width());
                theme::section(ui, "Network");
                ui.add_space(6.0);
                egui::Grid::new("s-net").num_columns(2).spacing([24.0, 10.0]).min_col_width(150.0).show(ui, |ui| {
                    ui.label("Host port (UDP)");
                    changed |= ui.add(egui::DragValue::new(&mut self.settings.port).range(1024..=65535)).changed();
                    ui.end_row();
                    ui.label("Rendezvous service");
                    ui.vertical(|ui| {
                        let hint = if self.pack.ini_rendezvous.is_empty() { "host:port, for room codes and the internet list".to_string() } else { self.pack.ini_rendezvous.clone() };
                        changed |= ui.add(egui::TextEdit::singleline(&mut self.settings.rendezvous).hint_text(hint).desired_width(300.0)).changed();
                        ui.label(RichText::new("Empty: the pack's vimp.ini's. Room codes, hole punching and the internet list come from it.").color(FAINT).size(12.0));
                    });
                    ui.end_row();
                    ui.label("Internet list");
                    changed |= ui.checkbox(&mut self.settings.show_public, "show the rendezvous service's public server list").changed();
                    ui.end_row();
                    ui.label("");
                    changed |= ui.checkbox(&mut self.settings.list_my_server, "when I host, put my server on that list (anyone can see its name and address)").changed();
                    ui.end_row();
                });
            });
            ui.add_space(12.0);
            changed |= self.host_settings(ui);
            ui.add_space(10.0);
            ui.label(RichText::new(if self.demo.is_some() { "Demo mode: settings are not saved.".to_string() } else { format!("Saved in {}", self.ini_path.display()) }).color(FAINT).size(12.0));
        });
        if changed {
            self.changed();
            self.recheck_pack();
        }
    }
}

/// Settings > Your server: what the browser shows when this PC hosts, with a preview.
impl App {
    fn host_settings(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        theme::card(ui, |ui| {
            ui.set_width(ui.available_width());
            theme::section(ui, "Your server");
            ui.label(RichText::new("What the server browser shows when you host. Empty: the pack's vimp.ini (server_name, server_tags...), else the listen server's server.cfg.").color(FAINT).size(12.0));
            ui.add_space(8.0);
            let h = &mut self.settings.host;
            egui::Grid::new("s-host").num_columns(2).spacing([24.0, 10.0]).min_col_width(150.0).show(ui, |ui| {
                ui.label("Name");
                ui.vertical(|ui| {
                    changed |= ui.add(egui::TextEdit::singleline(&mut h.name).hint_text("e.g. ^5Vice ^7Nights").desired_width(420.0)).changed();
                    ui.label(RichText::new("^1 to ^9 colour what follows (^7 back to white).").color(FAINT).size(12.0));
                });
                ui.end_row();
                ui.label("Description");
                changed |= ui.add(egui::TextEdit::multiline(&mut h.description).hint_text("What players find there").desired_rows(2).desired_width(420.0)).changed();
                ui.end_row();
                ui.label("Tags");
                changed |= ui.add(egui::TextEdit::singleline(&mut h.tags).hint_text("racing, freeroam, eu").desired_width(420.0)).changed();
                ui.end_row();
                ui.label("Game mode");
                changed |= ui.add(egui::TextEdit::singleline(&mut h.gametype).hint_text("Freeroam").desired_width(200.0)).changed();
                ui.end_row();
                ui.label("Icon");
                changed |= ui.add(egui::TextEdit::singleline(&mut h.icon).hint_text("https://.../icon.png").desired_width(420.0)).changed();
                ui.end_row();
                ui.label("Banner");
                changed |= ui.add(egui::TextEdit::singleline(&mut h.banner).hint_text("https://.../banner.png").desired_width(420.0)).changed();
                ui.end_row();
                ui.label("Max players");
                changed |= ui.add(egui::DragValue::new(&mut h.max_players).range(0..=1024)).on_hover_text("0: server.cfg's sv_maxclients").changed();
                ui.end_row();
            });
            // The descriptions are one line in the ini.
            if h.description.contains(['\r', '\n']) {
                h.description = h.description.replace(['\r', '\n'], " ");
            }
            ui.add_space(10.0);
            theme::section(ui, "Preview");
            let h = self.settings.host.clone();
            let name = if h.name.trim().is_empty() { format!("{}'s server", clean_name(&self.settings.name)) } else { h.name.trim().to_string() };
            let preview = Row {
                key: "preview".into(),
                name,
                address: format!("this PC, UDP {}", self.settings.port),
                state: Some(list::State::Up),
                clients: 1,
                max_clients: if h.max_players == 0 { 8 } else { h.max_players },
                ping_ms: Some(1),
                password: Some(false),
                protocol: Some(self.ours()),
                description: h.description.trim().to_string(),
                tags: vimp_proto::status::parse_tags(&h.tags),
                public: self.settings.list_my_server,
                ..Default::default()
            };
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::hover());
            paint_row(ui, r, &preview, false, false, false, self.ours());
            if !self.settings.list_my_server {
                ui.label(RichText::new("Not on the internet list: turn on \"when I host, put my server on that list\" above. LAN players see it anyway.").color(FAINT).size(12.0));
            }
        });
        changed
    }
}

/// Saves: import from another folder or a zip, back up to a zip.
impl App {
    fn saves_job(&mut self, busy: &str, job: impl FnOnce(&mpsc::Sender<SavesMsg>) -> SavesMsg + Send + 'static) {
        if self.saves.rx.is_some() || self.demo.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let m = job(&tx);
            let _ = tx.send(m);
        });
        self.saves.rx = Some(rx);
        self.saves.busy = Some(busy.into());
        self.saves.note = None;
    }

    fn poll_saves(&mut self) {
        let Some(rx) = &self.saves.rx else { return };
        let mut finished = false;
        loop {
            match rx.try_recv() {
                Ok(SavesMsg::Progress(p)) => self.saves.busy = Some(p),
                Ok(SavesMsg::Cancelled) => finished = true,
                Ok(SavesMsg::Found(r)) => {
                    match r {
                        Ok(f) => {
                            self.saves.bring_settings = f.settings.is_some();
                            self.saves.bring_cache = f.cache.is_some();
                            self.saves.found = Some(f);
                        }
                        Err(e) => self.saves.note = Some((e, RED)),
                    }
                    finished = true;
                }
                Ok(SavesMsg::Imported(r)) => {
                    match r {
                        Ok(i) => {
                            self.message = Some((format!("imported {} saves", i.containers.len()), GREEN));
                            self.saves.note = Some((i.message(), GREEN));
                        }
                        Err(e) => self.saves.note = Some((format!("Nothing was imported: {e}"), RED)),
                    }
                    finished = true;
                }
                Ok(SavesMsg::BackedUp(r)) => {
                    self.saves.note = Some(match r {
                        Ok(m) => (m, GREEN),
                        Err(e) => (format!("No backup was made: {e}"), RED),
                    });
                    finished = true;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    finished = true;
                    break;
                }
            }
        }
        if finished {
            self.saves.rx = None;
            self.saves.busy = None;
        }
    }

    /// Why saves cannot be imported or backed up now.
    fn saves_blocked(&self) -> Option<String> {
        if self.demo.is_some() {
            return Some("not in demo mode".into());
        }
        if self.game.is_some() {
            return Some("close the game first".into());
        }
        if self.upd.busy() {
            return Some("updating the pack: wait a moment".into());
        }
        if self.saves.rx.is_some() {
            return Some("busy".into());
        }
        None
    }

    fn look_for_saves(&mut self, pick: Option<fn() -> Option<PathBuf>>, path: Option<PathBuf>) {
        self.saves.found = None;
        self.saves_job("looking for saves", move |tx| {
            let path = match (path, pick) {
                (Some(p), _) => p,
                (None, Some(pick)) => match pick() {
                    Some(p) => p,
                    None => return SavesMsg::Cancelled,
                },
                (None, None) => return SavesMsg::Cancelled,
            };
            let _ = tx.send(SavesMsg::Progress(format!("looking for saves in {}", path.display())));
            SavesMsg::Found(saves::find(&path))
        });
    }

    fn saves_ui(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "Saves");
        ui.add_space(4.0);
        let layout = Layout::of(&self.pack.dir);
        let have = if self.demo.is_some() { Vec::new() } else { layout.containers() };
        ui.label(RichText::new(format!("{} save{} in {}", have.len(), if have.len() == 1 { "" } else { "s" }, layout.saves().display())).color(DIM));
        ui.add_space(6.0);
        let blocked = self.saves_blocked();
        let can = blocked.is_none();
        let hover = |r: egui::Response| match &blocked {
            Some(b) => r.on_disabled_hover_text(b.clone()),
            None => r,
        };
        ui.horizontal_wrapped(|ui| {
            let r = hover(ui.add_enabled(can, egui::Button::new("Import saves...")))
                .on_hover_text("From an older VIMP pack, a larp, Darner or VIctory folder, or a folder with SARC~ and Player~ saves");
            if r.clicked() {
                self.look_for_saves(Some(|| vimp_launcher::dialog::pick_folder("Pick the folder with the saves: an older VIMP pack, a larp, Darner or VIctory folder, or the saves folder itself")), None);
            }
            if hover(ui.add_enabled(can, egui::Button::new("From a .zip..."))).clicked() {
                self.look_for_saves(Some(|| vimp_launcher::dialog::pick_zip("Pick a zip with saves")), None);
            }
            let r = hover(ui.add_enabled(can && !have.is_empty(), egui::Button::new("Back up saves...")));
            let r = if have.is_empty() && can { r.on_disabled_hover_text("no saves here yet") } else { r };
            if r.clicked() {
                self.back_up(layout.clone());
            }
        });
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.saves.path).hint_text("or paste a folder or .zip").desired_width(320.0));
            let typed = pack::clean_dir(&self.saves.path);
            if hover(ui.add_enabled(can && !typed.as_os_str().is_empty(), egui::Button::new("Look"))).clicked() {
                self.look_for_saves(None, Some(typed));
            }
        });
        if let Some(pl) = self.saves.public_larp.clone()
            && self.demo.is_none()
            && !same_place(&pl.join("data"), &layout.data)
        {
            ui.horizontal_wrapped(|ui| {
                ui.small("Saves from public larp found.");
                if hover(ui.add_enabled(can, egui::Button::new("Import them..."))).on_hover_text(pl.display().to_string()).clicked() {
                    self.look_for_saves(None, Some(pl));
                }
            });
        }
        if let Some(b) = &self.saves.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.small(b.clone());
            });
        }
        if let Some((n, c)) = &self.saves.note {
            ui.label(RichText::new(n).color(*c).small());
        }
    }

    fn back_up(&mut self, layout: Layout) {
        let folder = self.pack.dir.clone();
        self.saves_job("backing up the saves", move |tx| {
            let name = format!("vimp-saves-{}.zip", When::now().stamp());
            let Some(dest) = vimp_launcher::dialog::save_zip("Back up the saves to", &name) else { return SavesMsg::Cancelled };
            if let Some(why) = saves::game_running(&folder) {
                return SavesMsg::BackedUp(Err(format!("{why}, so the saves are complete")));
            }
            let _ = tx.send(SavesMsg::Progress(format!("writing {}", dest.display())));
            SavesMsg::BackedUp(saves::backup_zip(&layout, &dest).map(|(n, size)| {
                format!(
                    "Saves backed up to {} ({n} files, {}). To bring them back, use Import saves > From a .zip.",
                    dest.display(),
                    vimp_launcher::manifest::size_text(size)
                )
            }))
        });
    }

    fn start_import(&mut self, found: Found) {
        let folder = self.pack.dir.clone();
        let layout = Layout::of(&folder);
        let opts = saves::Options { settings: self.saves.bring_settings && found.settings.is_some(), cache: self.saves.bring_cache && found.cache.is_some() };
        self.saves_job("importing", move |tx| {
            let stop = || saves::game_running(&folder);
            let mut progress = |p: String| {
                let _ = tx.send(SavesMsg::Progress(p));
            };
            let hooks = saves::Hooks { stop: &stop, fail_move: None, progress: &mut progress };
            SavesMsg::Imported(saves::import(&layout, &found, opts, hooks, When::now()))
        });
    }

    /// The import dialog: what was found, the options, and Import / Cancel.
    fn import_window(&mut self, ctx: &egui::Context) {
        let Some(found) = self.saves.found.clone() else { return };
        let layout = Layout::of(&self.pack.dir);
        let mut open = true;
        let mut go = false;
        let mut cancel = false;
        egui::Window::new("Import saves").collapsible(false).resizable(false).default_width(560.0).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).open(&mut open).show(ctx, |ui| {
            ui.label(format!("Found {} save{} in {}:", found.containers.len(), if found.containers.len() == 1 { "" } else { "s" }, found.describe()));
            ui.small(found.location());
            ui.add_space(4.0);
            egui::Grid::new("found").striped(true).num_columns(3).spacing([16.0, 4.0]).show(ui, |ui| {
                for h in ["Save", "Modified", "Size"] {
                    ui.label(RichText::new(h).strong());
                }
                ui.end_row();
                let here = layout.containers();
                for c in &found.containers {
                    let replaces = here.iter().any(|h| h.eq_ignore_ascii_case(&c.name));
                    ui.monospace(&c.name).on_hover_text(if replaces { "replaces the save with this name here" } else { "new here" });
                    ui.label(c.modified.map_or("?".into(), |m| m.to_string()));
                    ui.label(vimp_launcher::manifest::size_text(c.size));
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
            ui.add_enabled_ui(found.settings.is_some(), |ui| {
                ui.checkbox(&mut self.saves.bring_settings, "Also bring settings (settings.xml: the game's options)");
            });
            if found.settings.is_none() {
                ui.small("(no settings.xml there)");
            }
            if let Some(c) = &found.cache {
                ui.checkbox(
                    &mut self.saves.bring_cache,
                    format!("Also bring the shader cache ({}, so the first start does not compile shaders again)", vimp_launcher::manifest::size_text(c.size)),
                );
            }
            ui.add_space(6.0);
            let replaced = found.containers.iter().filter(|c| layout.containers().iter().any(|h| h.eq_ignore_ascii_case(&c.name))).count();
            ui.small(format!(
                "They go to {}. {} Your current saves are backed up first to {}. Nothing else is changed or deleted.",
                layout.profile().display(),
                if replaced > 0 { format!("{replaced} save(s) with the same name are replaced.") } else { "No save here has the same name.".to_string() },
                layout.root.join("saves-backup-<date-time>").display()
            ));
            ui.add_space(6.0);
            let blocked = self.saves_blocked();
            ui.horizontal(|ui| {
                let r = ui.add_enabled(blocked.is_none() && !found.containers.is_empty(), egui::Button::new(RichText::new("Import").strong()));
                let r = match &blocked {
                    Some(b) => r.on_disabled_hover_text(b.clone()),
                    None => r,
                };
                go = r.clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if go {
            self.saves.found = None;
            self.start_import(found);
        } else if cancel || !open {
            self.saves.found = None;
        }
    }
}

fn same_place(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// `--shot`: once the window has settled, save a frame as PNG and close.
impl App {
    fn take_shot(&mut self, ctx: &egui::Context) {
        let Some(s) = &mut self.shot else { return };
        if s.done.load(std::sync::atomic::Ordering::Acquire) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(50));
        if s.asked || self.started.elapsed() < Duration::from_millis(1500) {
            return;
        }
        s.asked = true;
        let (path, done) = (s.path.clone(), s.done.clone());
        ctx.request_screenshot(move |img| {
            let [w, h] = img.resolution();
            let bytes: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
            if let Err(e) = image::save_buffer(&path, &bytes, w as u32, h as u32, image::ExtendedColorType::Rgba8) {
                eprintln!("cannot save {}: {e}", path.display());
            }
            done.store(true, std::sync::atomic::Ordering::Release);
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !self.styled {
            theme::apply(&ctx);
            self.styled = true;
        }
        self.tick();
        self.track_connect();
        egui::Panel::left("rail").exact_size(RAIL_W).resizable(false).show_separator_line(false).frame(egui::Frame::new().fill(theme::RAIL)).show(ui, |ui| self.rail(ui));
        egui::Panel::top("top").exact_size(68.0).resizable(false).show_separator_line(false).frame(egui::Frame::new().fill(theme::BG)).show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("status").exact_size(30.0).resizable(false).show_separator_line(false).frame(egui::Frame::new().fill(theme::RAIL)).show(ui, |ui| self.status_bar(ui));
        if self.page.lists() {
            let w = (ui.available_width() * 0.3).clamp(320.0, DETAIL_W);
            egui::Panel::right("detail")
                .exact_size(w)
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::new().fill(PANEL))
                .show(ui, |ui| self.detail(ui));
        }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::BG).inner_margin(egui::Margin::symmetric(24, 0))).show(ui, |ui| match self.page {
            Page::Home => self.home(ui),
            Page::Saves => self.saves_page(ui),
            Page::Settings => self.settings_page(ui),
            _ => self.list_page(ui),
        });
        self.connect_overlay(&ctx);
        if let Some(from) = self.restart_from.take() {
            // The launcher was replaced: start the new one (same path) and close this one.
            if self.dirty.is_some() {
                self.save_now();
            }
            match self.self_exe.as_deref().map(|exe| update::restart(exe, &from)) {
                Some(Ok(_)) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                Some(Err(e)) => self.message = Some((format!("the launcher was updated; start it again ({e})"), AMBER)),
                None => self.message = Some(("the launcher was updated; start it again".into(), AMBER)),
            }
        }
        self.import_window(&ctx);
        self.take_shot(&ctx);
        let busy = self.game.is_some() || self.browser.waiting() || self.pending.is_some() || self.upd.busy() || self.saves.rx.is_some() || self.connect.is_some();
        ctx.request_repaint_after(if busy { Duration::from_millis(50) } else { Duration::from_millis(500) });
        if ui.input(|i| i.viewport().close_requested()) && self.dirty.is_some() {
            self.save_now();
        }
    }
}

fn main() -> eframe::Result {
    let a = args();
    let size = a.size.unwrap_or([1320.0, 820.0]);
    let mut viewport = egui::ViewportBuilder::default().with_title("vimp").with_inner_size(size).with_min_inner_size([1040.0, 600.0]);
    if a.shot.is_some() {
        // A screenshot run does not take the focus from whatever has it.
        viewport = viewport.with_active(false);
    }
    if let Some(p) = a.pos {
        viewport = viewport.with_position(p);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("vimp launcher", options, Box::new(move |_cc| Ok(Box::new(App::new(&a)))))
}
