//! vimp launcher: the window. Over a darkened GTA VI scene: Home (play, last server, top
//! servers, featured server, host, story mode, news), the server list (search, `> address`
//! direct connect, filters with tag counts, featured servers), a server's page (header,
//! details, resources, players) and the connecting screen; saves and settings. The game is started
//! through the pack's play.ps1 (see launch.rs), the pack is kept up to date from GitHub Releases
//! (see update.rs), saves are found, imported and backed up by saves.rs. The look is in theme.rs,
//! the list's filters in list.rs, streamer mode in streamer.rs.
//!
//! `--demo` shows invented servers and starts nothing (see demo.rs); `--shot <file.png>` renders
//! the demo off-screen, saves a frame and closes (for screenshots without touching the screen).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use eframe::egui::text::{LayoutJob, TextFormat, TextWrapping};
use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Rect, RichText, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};
use vimp_client::{ClientConfig, RESOURCE_CACHE_DIR, ResourceProgress, prefetch_resources};
use vimp_launcher::browser::{Browser, Status, Verdict, key_of, resolve};
use vimp_launcher::game_settings::{self, GameSettings, Section};
use vimp_launcher::launch::{Console, KEEP_RAM_MAX, LaunchSpec, Mode, Outcome, Running, Said, clean_name, newest_log, parse_line};
use vimp_launcher::list::{self, Row, SortBy};
use vimp_launcher::master;
use vimp_launcher::pack::{self, PackReport};
use vimp_launcher::query::TIMEOUT;
use vimp_launcher::saves::{self, Found, Imported, Layout, When};
use vimp_launcher::settings::{self, Settings};
use vimp_launcher::streamer;
use vimp_launcher::theme::{self, ACCENT, ACCENT_TEXT, AMBER, CYAN, DIM, FAINT, GREEN, Icon, LINE, PICKED, PINK, RED, TEXT, bold_font, font, glass, glass_hi};
use vimp_launcher::update::{self, Applied, Feed, Token};
use vimp_proto::status::ServerInfo;

const REFRESH_EVERY: Duration = Duration::from_secs(20);
/// The layout is drawn for a window 1080 points high; other sizes are zoomed to it.
const DESIGN_H: f32 = 1080.0;
const TOP_H: f32 = 100.0;
/// The top bar's middle.
const BAR_Y: f32 = 56.0;
const ROW_PITCH: f32 = 40.0;
/// The background scene and the news picture (GTA VI loading-screen layers, darkened and blurred).
const BG_PNG: &[u8] = include_bytes!("../assets/vi-bg.png");
const NEWS_PNG: &[u8] = include_bytes!("../assets/vi-news.png");
const SITE: &str = "https://github.com/Geckomacabre/vimp";
const RELEASES: &str = "https://github.com/Geckomacabre/vimp/releases";
/// The Discord invite (empty: none yet; the link says so).
const DISCORD: &str = "";

/// What the update thread tells the window.
enum UpdMsg {
    Off(String),
    Progress(String, f32),
    /// The newest release: its version, its protocol and the size of what it changes here.
    Latest { version: String, protocol: Option<u16>, changes: Vec<String>, news: News },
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
        let news = News { title: checked.release.title.clone(), date: checked.release.date.clone(), notes: checked.release.notes.clone() };
        send(UpdMsg::Latest { version: checked.latest.version.clone(), protocol: checked.latest.protocol, changes: checked.plan.lines(), news });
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

/// The window's pages. Servers, History and Favourites are the server list's three tabs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Home,
    Servers,
    Favourites,
    History,
    /// One server's page (`App::selected`).
    Detail,
    Saves,
    Settings,
    Legal,
}

impl Page {
    fn lists(self) -> bool {
        matches!(self, Page::Servers | Page::Favourites | Page::History)
    }

    /// Pages under the server list's top bar (search, tabs, filter).
    fn browsing(self) -> bool {
        self.lists() || self == Page::Detail
    }
}

/// A release's notes, for the news column.
#[derive(Clone, Debug, Default)]
struct News {
    title: String,
    date: String,
    notes: String,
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
    Resources,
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
            Phase::Resources => 2,
            Phase::Starting => 3,
            Phase::Joining => 4,
            Phase::Joined => 5,
            Phase::Failed(_) => 0,
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "server" => Phase::Server,
            "pack" => Phase::Pack,
            "resources" => Phase::Resources,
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
    resources: Option<ResourceProgress>,
    /// Demo: a fixed step (screenshots), or a made-up progression.
    demo: bool,
    frozen: Option<Phase>,
}

enum PrefetchEvent {
    Progress(ResourceProgress),
    Finished(Result<ResourceProgress, String>),
}

struct PrefetchJob {
    events: mpsc::Receiver<PrefetchEvent>,
    cancel: Arc<AtomicBool>,
    pack_dir: PathBuf,
    target: String,
    password: String,
    server_name: String,
}

impl Drop for PrefetchJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Demo mode: invented rows, nothing asked, started or saved.
struct Demo {
    rows: Vec<Row>,
}

/// `--shot`: save a frame and close.
struct Shot {
    path: PathBuf,
    asked: bool,
    frames: u32,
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
    /// The server whose page is open (or was last opened).
    selected: Option<String>,
    /// Where the server page's Back goes.
    back_to: Page,
    /// The server page was opened from Home.
    prev_home: bool,
    direct: String,
    password: String,
    pack: PackReport,
    pack_at: Instant,
    refreshed: Option<Instant>,
    game: Option<Running>,
    outcome: Option<Outcome>,
    message: Option<(String, Color32)>,
    /// The message shown at the bottom, and since when (it goes after a while).
    toast: Option<(String, Instant)>,
    show_output: bool,
    /// A Connect waiting for the server's status: (target, since).
    pending: Option<(String, Instant)>,
    prefetch: Option<PrefetchJob>,
    /// The master list being read, when it was last asked for, and why it could not be read.
    master_rx: Option<mpsc::Receiver<Result<Vec<vimp_proto::master::Listed>, String>>>,
    master_read: Option<Instant>,
    master_error: Option<String>,
    /// A join link being looked up: (its id, the answer).
    join_rx: Option<(String, mpsc::Receiver<Result<std::net::SocketAddrV4, String>>)>,
    upd: Upd,
    upd_rx: Option<mpsc::Receiver<UpdMsg>>,
    /// The newest release: version and protocol (once a check has read it).
    latest: Option<(String, Option<u16>)>,
    /// The newest release's notes (Home's news column).
    news: Option<News>,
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
    /// The Filter menu, the sort menu and the Direct connect box are open.
    filter_open: bool,
    sort_open: bool,
    direct_open: bool,
    /// Home's top servers: the one shown, and since when (they take turns).
    hero: usize,
    hero_at: Instant,
    bg: Option<egui::TextureHandle>,
    news_img: Option<egui::TextureHandle>,
    demo: Option<Demo>,
    shot: Option<Shot>,
    started: Instant,
    styled: bool,
    /// larp's settings files of the pack (read when Settings opens) and the last write's note.
    game_ini: Option<GameSettings>,
    game_note: Option<(String, Color32)>,
}

fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_else(|| PathBuf::from("."))
}

/// The command line: `--demo`, `--page <p>`, `--select <n|key>`, `--connect <phase>`,
/// `--search <text>`, `--filter`, `--sort`, `--direct`, `--streamer`, `--shot <png>`,
/// `--size <WxH>`, `--pos <x,y>`; `--after-update <from>` from the updater.
#[derive(Default)]
struct Args {
    demo: bool,
    page: Option<String>,
    select: Option<String>,
    connect: Option<String>,
    search: Option<String>,
    filter: bool,
    sort: bool,
    direct: bool,
    streamer: bool,
    shot: Option<PathBuf>,
    size: Option<[f32; 2]>,
    pos: Option<[f32; 2]>,
    after_update: Option<String>,
    /// A `vimp://join/<id>` link (the launcher started from a browser).
    link: Option<String>,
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
            "--filter" => a.filter = true,
            "--sort" => a.sort = true,
            "--direct" => a.direct = true,
            "--streamer" => a.streamer = true,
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
            s if master::link_arg(&[s.to_string()]).is_some() => a.link = master::link_arg(&[s.to_string()]),
            _ => {}
        }
    }
    // A screenshot is always of the demo: nothing real is asked, shown or started.
    a.demo |= a.shot.is_some();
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
            Settings { name: "Player".into(), host, streamer: a.streamer, show_public: true, ..Default::default() }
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
            _ => (Page::Home, Source::All),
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
            back_to: Page::Servers,
            prev_home: false,
            direct: String::new(),
            password: String::new(),
            pack: PackReport::default(),
            pack_at: Instant::now(),
            refreshed: None,
            game: None,
            outcome: None,
            message: None,
            toast: None,
            show_output: false,
            pending: None,
            prefetch: None,
            master_rx: None,
            master_read: None,
            master_error: None,
            join_rx: None,
            upd: if demo.is_some() { Upd::UpToDate } else { Upd::Checking("starting".into(), 0.0) },
            upd_rx: None,
            latest: None,
            news: None,
            upd_changes: Vec::new(),
            self_exe: std::env::current_exe().ok(),
            restart_from: None,
            installed: None,
            saves: SavesUi { public_larp: saves::public_larp_dir(), ..Default::default() },
            last: HashMap::new(),
            connect: None,
            filter_open: a.filter,
            sort_open: a.sort,
            direct_open: a.direct,
            hero: 0,
            hero_at: Instant::now(),
            bg: None,
            news_img: None,
            demo,
            shot: a.shot.clone().map(|path| Shot { path, asked: false, frames: 0, done: Default::default() }),
            started: Instant::now(),
            game_ini: None,
            game_note: None,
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
                "detail" => Page::Detail,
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
            let rows = app.all_rows();
            let pick = |app: &App, s: &String| {
                let list_page = if app.page == Page::Detail { Page::Servers } else { app.page };
                s.parse::<usize>().ok().and_then(|i| app.visible_rows_of(list_page).get(i).map(|r| r.key.clone())).unwrap_or_else(|| s.clone())
            };
            app.selected = a.select.as_ref().map(|s| pick(&app, s));
            if app.page == Page::Detail && app.selected.is_none() {
                app.selected = rows.first().map(|r| r.key.clone());
            }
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
        if app.page == Page::Detail {
            app.page = Page::Servers;
        }
        app.recheck_pack();
        app.message = app.browser.error.clone().map(|e| (e, RED));
        if let Some(from) = &a.after_update {
            app.message = Some((format!("the launcher was updated (from {})", if from.is_empty() { "an older one" } else { from }), GREEN));
        }
        app.check_updates(a.after_update.is_some());
        app.register_links();
        if let Some(l) = &a.link {
            app.page = Page::Servers;
            app.open_link(l);
        }
        app
    }

    /// `vimp://` links open this launcher (registered again when it has moved). Real starts only:
    /// never the demo or a screenshot run.
    fn register_links(&mut self) {
        let Some(exe) = self.self_exe.clone() else { return };
        let path = exe.display().to_string();
        if self.demo.is_some() || self.settings.url_scheme == path {
            return;
        }
        match master::register_url_scheme(&exe) {
            Ok(()) => {
                self.settings.url_scheme = path;
                self.changed();
            }
            Err(e) => self.message = Some((e, AMBER)),
        }
    }

    /// The master list's address (the setting, else vimp's).
    fn master(&self) -> Result<String, String> {
        master::master_url(&self.settings.master_url)
    }

    /// A join link's id, if `text` is one (`vimp://join/<id>` or this master's `/join/<id>`).
    fn link_id(&self, text: &str) -> Option<String> {
        vimp_proto::master::join_id(text, &self.master().ok()?)
    }

    /// Is `text` something Connect understands: an address, a code or a join link?
    fn joinable(&self, text: &str) -> bool {
        self.demo.is_some() || key_of(text, self.settings.port).is_some() || self.link_id(text).is_some()
    }

    /// Opens a join link: the listed server's address if it is known, else the master is asked.
    fn open_link(&mut self, text: &str) {
        let Some(id) = self.link_id(text) else {
            self.message = Some(("not a vimp join link".into(), RED));
            return;
        };
        if let Some(addr) = self.browser.by_join_id(&id).and_then(|e| e.addr) {
            self.connect_to(&addr.to_string());
            return;
        }
        match self.master() {
            Ok(m) => {
                self.message = Some(("looking up the join link...".into(), AMBER));
                self.join_rx = Some((id.clone(), master::spawn_join(m, id)));
            }
            Err(e) => self.message = Some((e, RED)),
        }
    }

    /// Reads the master list again if it is due (at most once a minute).
    fn read_master(&mut self, force: bool) {
        if self.demo.is_some() || self.master_rx.is_some() {
            return;
        }
        if !force && self.master_read.is_some_and(|t| t.elapsed() < master::LIST_EVERY) {
            return;
        }
        self.master_read = Some(Instant::now());
        match self.master() {
            Ok(m) => self.master_rx = Some(master::spawn_list(m)),
            Err(e) => self.master_error = Some(e),
        }
    }

    fn poll_master(&mut self) {
        let now = Instant::now();
        if let Some(rx) = &self.master_rx {
            match rx.try_recv() {
                Ok(r) => {
                    self.master_rx = None;
                    match r {
                        Ok(list) => {
                            self.master_error = None;
                            let rv = resolve(&self.rendezvous());
                            self.browser.set_master(list, rv, now);
                        }
                        Err(e) => self.master_error = Some(e),
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => self.master_rx = None,
            }
        }
        if let Some((id, rx)) = &self.join_rx {
            let id = id.clone();
            match rx.try_recv() {
                Ok(r) => {
                    self.join_rx = None;
                    match r {
                        Ok(addr) => {
                            self.browser.ensure(&addr.to_string());
                            if let Some(e) = self.browser.entries.iter_mut().find(|e| e.target == addr.to_string()) {
                                e.join_id = Some(id);
                            }
                            self.connect_to(&addr.to_string());
                        }
                        Err(e) => self.message = Some((format!("join link: {e}"), RED)),
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => self.join_rx = None,
            }
        }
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
                Ok(UpdMsg::Latest { version, protocol, changes, news }) => {
                    self.latest = Some((version, protocol));
                    self.news = Some(news);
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
        self.read_master(false);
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
            license_key: self.settings.license_key.clone(),
            master: self.settings.master_url.clone(),
            host_password: self.settings.host_password.clone(),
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
        if self.prefetch.is_some() {
            return Some("downloading resources first".into());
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
        match decision {
            JoinDecision::Refuse(why) => {
                let advice = match verdict(&status, self.pack.protocol()) {
                    Verdict::Mismatch { server, ours } => format!(" {}", update::mismatch_advice(server, ours, self.latest_protocol())),
                    _ => String::new(),
                };
                self.message = Some((format!("{why}{advice}"), RED));
                return;
            }
            JoinDecision::Go(_) => self.start_prefetch(key),
            JoinDecision::Wait => {}
        }
    }

    fn start_prefetch(&mut self, target: String) {
        self.recheck_pack();
        if let Some(why) = self.blocked() {
            self.message = Some((why, RED));
            return;
        }

        let pack_dir = self.pack.dir.clone();
        let script_dir = Path::new(pack::VIMP_ASI).parent().expect("vimp.asi lives in the scripts folder");
        let cfg = ClientConfig {
            name: clean_name(&self.settings.name),
            password: self.password.clone(),
            default_port: self.settings.port,
            cache_dir: Some(pack_dir.join(script_dir).join(RESOURCE_CACHE_DIR)),
            rendezvous: resolve(&self.rendezvous()),
            ..Default::default()
        };
        let (send, events) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::clone(&cancel);
        let download_target = target.clone();
        let worker = std::thread::Builder::new().name("vimp-prefetch".into()).spawn(move || {
            let result = prefetch_resources(cfg, &download_target, |progress| {
                let _ = send.send(PrefetchEvent::Progress(progress));
            }, || cancelled.load(Ordering::Relaxed));
            let _ = send.send(PrefetchEvent::Finished(result));
        });
        if let Err(error) = worker {
            self.message = Some((format!("could not start resource download ({})", error.kind()), RED));
            return;
        }
        let server_name = self.browser.get(&target).and_then(|e| e.info()).map(|i| i.hostname.clone()).unwrap_or_default();
        self.prefetch = Some(PrefetchJob { events, cancel, pack_dir, target, password: self.password.clone(), server_name });
        if let Some(connect) = &mut self.connect {
            connect.reached = Phase::Resources.step();
        }
    }

    fn poll_prefetch(&mut self) {
        let Some(job) = &self.prefetch else { return };
        let result = loop {
            match job.events.try_recv() {
                Ok(PrefetchEvent::Progress(progress)) => {
                    if let Some(connect) = &mut self.connect {
                        connect.resources = Some(progress);
                    }
                }
                Ok(PrefetchEvent::Finished(result)) => break result,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => break Err("the resource download stopped unexpectedly".into()),
            }
        };
        let job = self.prefetch.take().expect("active resource download");
        let progress = match result {
            Ok(progress) => progress,
            Err(error) => {
                self.message = Some((error, RED));
                return;
            }
        };
        if let Some(connect) = &mut self.connect {
            connect.resources = Some(progress);
        }
        self.recheck_pack();
        if self.pack.dir != job.pack_dir {
            self.message = Some(("the game pack changed during the resource download".into(), RED));
            return;
        }
        if self.start(Mode::Join { target: job.target.clone(), password: job.password.clone() }) {
            self.settings.add_recent(&job.target, &job.server_name);
            self.changed();
            self.message = Some(("resources ready; starting the game".into(), GREEN));
        }
    }

    fn host(&mut self) {
        if self.demo.is_some() {
            self.message = Some(("Demo mode: hosting is not started.".into(), CYAN));
            return;
        }
        if self.start(Mode::Host) {
            let unlisted = self.settings.list_my_server && self.settings.license_key.is_empty() && self.rendezvous().trim().is_empty();
            let note = if unlisted { " (not on the internet list: Settings > Your server needs a listing key)" } else { "" };
            self.message = Some((format!("starting the game as host on UDP {}{note}", self.settings.port), if unlisted { AMBER } else { GREEN }));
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
        self.poll_master();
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
            // larp's F10 menu may have changed its settings files: read again.
            self.game_ini = None;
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

    /// The rows of the list page shown, or of the list a server page was opened from (before
    /// filters).
    fn page_rows(&self) -> Vec<Row> {
        self.page_rows_of(if self.page.lists() { self.page } else { self.back_to })
    }

    fn page_rows_of(&self, page: Page) -> Vec<Row> {
        let all = self.all_rows();
        let port = self.settings.port;
        let saved = |list: &[settings::Saved]| -> Vec<Row> {
            list.iter()
                .filter_map(|s| if self.demo.is_some() { Some(s.target.clone()) } else { key_of(&s.target, port) })
                .filter_map(|k| all.iter().find(|r| r.key == k).cloned())
                .collect()
        };
        match page {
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
        self.visible_rows_of(if self.page.lists() { self.page } else { self.back_to })
    }

    fn visible_rows_of(&self, page: Page) -> Vec<Row> {
        let rows = self.page_rows_of(page);
        list::visible(&rows, &self.settings.filters, self.ours()).into_iter().map(|i| rows[i].clone()).collect()
    }

    fn set_page(&mut self, p: Page) {
        if self.page == p {
            return;
        }
        self.page = p;
        if p == Page::Settings {
            self.game_ini = None;
        }
        self.filter_open = false;
        self.sort_open = false;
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
        self.connect = Some(Connect { key: key.to_string(), name, opened: Instant::now(), launched: false, reached: 0, asked: None, joined_at: None, resources: None, demo: self.demo.is_some(), frozen: None });
        if self.demo.is_none() {
            self.join(key);
        }
    }

    /// Connect pressed on a server (or typed in Direct connect).
    fn connect_to(&mut self, target: &str) {
        if self.demo.is_none() && key_of(target, self.settings.port).is_none() && self.link_id(target).is_some() {
            self.open_link(target);
            return;
        }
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
                t if t < 5.0 => Phase::Resources,
                t if t < 7.0 => Phase::Starting,
                t if t < 10.0 => Phase::Joining,
                _ => Phase::Joined,
            };
        }
        if self.pending.as_ref().is_some_and(|(k, _)| *k == c.key) {
            return Phase::Server;
        }
        if self.prefetch.is_some() {
            return Phase::Resources;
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

    /// The connecting screen: a box over the darkened window with the steps, a bar and Cancel.
    fn connect_overlay(&mut self, ctx: &egui::Context) {
        let Some(c) = &self.connect else { return };
        let ph = self.phase(c);
        let row = self.row(&c.key);
        let streamer = self.settings.streamer;
        let (name, title_name) = match &row {
            Some(r) => (r.shown(streamer).title, r.shown(streamer).name),
            None => {
                let n = self.scrub(&c.name);
                (n.clone(), n)
            }
        };
        let (reached, failed) = match &ph {
            Phase::Failed(why) => (c.reached, Some(self.scrub(why))),
            p => (p.step(), None),
        };
        let output_line = self.game.as_ref().and_then(|g| g.output.iter().rev().find(|l| !l.trim().is_empty()).cloned()).map(|l| self.scrub(&l));
        let ours = self.ours();
        let resources = if c.demo && reached >= Phase::Resources.step() {
            let fraction = if reached > Phase::Resources.step() { 1.0 } else if c.frozen.is_some() { 0.62 }
                else { ((c.opened.elapsed().as_secs_f32() - 2.2) / 2.8).clamp(0.0, 1.0) };
            Some(ResourceProgress { files_done: (270.0 * fraction) as usize, files_total: 270,
                bytes_done: (4_000_000.0 * fraction) as u64, bytes_total: 4_000_000 })
        } else {
            c.resources
        };
        let mut cancel = false;
        let screen = ctx.content_rect();
        egui::Area::new(egui::Id::unique("connect-overlay")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
            let (r, _) = ui.allocate_exact_size(screen.size(), Sense::click_and_drag());
            let p = ui.painter();
            p.rect_filled(r, CornerRadius::ZERO, Color32::from_black_alpha(165));
            let card = Rect::from_center_size(r.center(), vec2(600.0, 470.0));
            p.rect_filled(card, CornerRadius::same(4), glass(242));
            // The server's icon and name.
            let tile = Rect::from_min_size(card.min + vec2(32.0, 32.0), Vec2::splat(64.0));
            theme::initial_tile(p, tile, &name, 4.0);
            let title = if failed.is_some() {
                "Could not connect"
            } else if ph == Phase::Joined {
                "You're in"
            } else {
                "Connecting"
            };
            p.text(pos2(tile.right() + 18.0, tile.top() + 4.0), Align2::LEFT_TOP, title, font(15.0), DIM);
            let g = p.layout_job(name_job(&title_name, 24.0, false, card.right() - tile.right() - 50.0, false, TEXT));
            p.galley(pos2(tile.right() + 18.0, tile.top() + 26.0), g, TEXT);
            let steps = ["Asking the server", "Checking your pack", "Loading resources", "Starting the game", "Joining the server"];
            let mut y = tile.bottom() + 46.0;
            for (i, s) in steps.iter().enumerate() {
                let at = pos2(card.left() + 46.0, y);
                let dot = Rect::from_center_size(at, Vec2::splat(24.0));
                let label_col = if failed.is_some() && i == reached {
                    p.circle_filled(at, 12.0, RED.gamma_multiply(0.25));
                    theme::icon(p, dot.shrink(6.0), Icon::Cross, RED);
                    TEXT
                } else if i < reached || ph == Phase::Joined {
                    p.circle_filled(at, 12.0, GREEN.gamma_multiply(0.2));
                    theme::icon(p, dot.shrink(6.0), Icon::Check, GREEN);
                    TEXT
                } else if i == reached && failed.is_none() {
                    p.circle_stroke(at, 11.0, Stroke::new(2.0, LINE));
                    let t = ui.input(|i| i.time) as f32;
                    let a0 = t * 5.0;
                    let arc: Vec<_> = (0..=16).map(|k| a0 + k as f32 / 16.0 * 4.2).map(|a| at + vec2(a.cos(), a.sin()) * 11.0).collect();
                    p.add(egui::Shape::line(arc, Stroke::new(2.5, ACCENT_TEXT)));
                    TEXT
                } else {
                    p.circle_stroke(at, 11.0, Stroke::new(1.5, LINE));
                    FAINT
                };
                p.text(pos2(at.x + 26.0, y), Align2::LEFT_CENTER, *s, font(16.0), label_col);
                let note = match i {
                    0 if reached == 0 && failed.is_none() => Some("waiting for its status".to_string()),
                    1 if reached >= 1 => Some(format!("protocol {ours}")),
                    2 if reached >= 2 => resources.map(|p| {
                        format!("{} / {} files   {:.0}%", p.files_done, p.files_total, (p.fraction() * 100.0).floor())
                    }).or_else(|| (failed.is_none()).then(|| "waiting for the file list".into())),
                    3 if reached == 3 => output_line.clone().or_else(|| Some("play.ps1 is starting the game".into())),
                    4 if reached == 4 => Some("the game joins once it has loaded".into()),
                    4 if ph == Phase::Joined => Some("joined".into()),
                    _ => None,
                };
                if let Some(n) = note {
                    let g = p.layout_job(single(n, 13.0, DIM, card.right() - (at.x + 230.0) - 32.0));
                    p.galley(pos2(card.right() - 32.0 - g.size().x, y - g.size().y / 2.0), g, DIM);
                }
                y += 40.0;
            }
            let frac = resources.map_or(0.0, ResourceProgress::fraction);
            let bar = Rect::from_min_size(pos2(card.left() + 32.0, y - 4.0), vec2(card.width() - 64.0, 4.0));
            p.rect_filled(bar, CornerRadius::same(2), glass_hi(255));
            p.rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * frac.clamp(0.0, 1.0), bar.height())), CornerRadius::same(2), ACCENT);
            if let Some(why) = &failed {
                let g = p.layout(why.clone(), font(13.5), RED, card.width() - 64.0);
                p.galley(pos2(card.left() + 32.0, bar.bottom() + 12.0), g, RED);
            }
            let label = match (&ph, failed.is_some()) {
                (_, true) | (Phase::Joined, _) => "Close",
                (Phase::Server | Phase::Resources, _) => "Cancel",
                _ => "Hide",
            };
            let btn = Rect::from_min_size(pos2(card.right() - 32.0 - 140.0, card.bottom() - 32.0 - 40.0), vec2(140.0, 40.0));
            let r = theme::flat_button(ui, btn, "connect-cancel", None, label, None, 15.0, true);
            let r = if label == "Hide" { r.on_hover_text("The game keeps starting; this screen just goes away.") } else { r };
            if r.clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                cancel = true;
            }
        });
        if cancel {
            if matches!(ph, Phase::Server | Phase::Resources) && !c.demo {
                self.pending = None;
                self.prefetch = None;
                self.message = Some(("cancelled".into(), AMBER));
            }
            self.connect = None;
        }
    }

    /// Direct connect: an address, address code or room code (masked in streamer mode).
    fn direct_modal(&mut self, ctx: &egui::Context) {
        if !self.direct_open {
            return;
        }
        let screen = ctx.content_rect();
        let mut close = false;
        let mut go = None;
        egui::Area::new(egui::Id::unique("direct-modal")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
            let (r, bg) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(r, CornerRadius::ZERO, Color32::from_black_alpha(150));
            let card = Rect::from_center_size(r.center(), vec2(560.0, 300.0));
            ui.painter().rect_filled(card, CornerRadius::same(4), glass(245));
            let p = ui.painter().clone();
            p.text(card.min + vec2(32.0, 30.0), Align2::LEFT_TOP, "Direct connect", font(24.0), TEXT);
            p.text(card.min + vec2(32.0, 66.0), Align2::LEFT_TOP, "An address (ip:port), an address code, a room code or a join link.", font(14.0), DIM);
            let field = Rect::from_min_size(card.min + vec2(32.0, 100.0), vec2(card.width() - 64.0, 40.0));
            let resp = input_box(ui, field, &mut self.direct, "ip:port, address code or room code", self.settings.streamer, 16.0);
            if self.direct.is_empty() && !self.settings.streamer {
                resp.request_focus();
            }
            let pw = Rect::from_min_size(field.left_bottom() + vec2(0.0, 12.0), field.size());
            input_box(ui, pw, &mut self.password, "Password (if it has one)", true, 16.0);
            let typed = self.direct.trim().to_string();
            let valid = !typed.is_empty() && self.joinable(&typed);
            if !typed.is_empty() && !valid {
                p.text(pos2(card.left() + 32.0, pw.bottom() + 14.0), Align2::LEFT_TOP, "not an address or code", font(13.5), AMBER);
            }
            let blocked = self.blocked();
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            let cb = Rect::from_min_size(pos2(card.right() - 32.0 - 150.0, card.bottom() - 30.0 - 40.0), vec2(150.0, 40.0));
            let c = theme::flat_button(ui, cb, "direct-go", None, "Connect", Some(ACCENT), 15.0, valid && blocked.is_none());
            let c = match &blocked {
                Some(b) => c.on_hover_text(b.clone()),
                None => c,
            };
            let xb = Rect::from_min_size(pos2(cb.left() - 12.0 - 120.0, cb.top()), vec2(120.0, 40.0));
            if theme::flat_button(ui, xb, "direct-cancel", None, "Cancel", None, 15.0, true).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                close = true;
            }
            if (c.clicked() || (enter && valid && blocked.is_none())) && valid {
                go = Some(typed);
            }
            if bg.clicked() && !card.contains(bg.interact_pointer_pos().unwrap_or(card.center())) {
                close = true;
            }
        });
        if let Some(t) = go {
            self.direct_open = false;
            if self.demo.is_none()
                && let Some(k) = key_of(&t, self.settings.port)
            {
                self.browser.ensure(&k);
            }
            self.connect_to(&t);
        } else if close {
            self.direct_open = false;
        }
    }
}

/// A text box over the photo; `masked`: what is typed shows as dots.
fn input_box(ui: &mut egui::Ui, r: Rect, text: &mut String, hint: &str, masked: bool, size: f32) -> egui::Response {
    ui.painter().rect(r, CornerRadius::same(3), Color32::from_rgba_unmultiplied(40, 40, 52, 220), Stroke::new(1.0, Color32::from_white_alpha(70)), StrokeKind::Inside);
    let inner = r.shrink2(vec2(12.0, 0.0));
    let te = egui::TextEdit::singleline(text).hint_text(RichText::new(hint).color(DIM)).frame(egui::Frame::NONE).font(font(size)).password(masked).desired_width(inner.width()).align(egui::Align2::LEFT_CENTER);
    ui.put(inner, te)
}

/// A server name in its colours (`base` where it has none), cut to `width`.
fn name_job(name: &str, size: f32, strong: bool, width: f32, dim: bool, base: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    let f = if strong { bold_font(size) } else { font(size) };
    for (t, c) in list::spans(name) {
        let col = c.map_or(base, theme::name_colour);
        job.append(&t, 0.0, TextFormat { font_id: f.clone(), color: if dim { col.gamma_multiply(0.45) } else { col }, ..Default::default() });
    }
    job.wrap = TextWrapping::truncate_at_width(width.max(20.0));
    job
}

fn single(text: impl Into<String>, size: f32, col: Color32, width: f32) -> LayoutJob {
    single_f(text, font(size), col, width)
}

fn single_f(text: impl Into<String>, f: FontId, col: Color32, width: f32) -> LayoutJob {
    let mut j = LayoutJob::simple_singleline(text.into(), f, col);
    j.wrap = TextWrapping::truncate_at_width(width.max(10.0));
    j
}

/// Text wrapped to `width`, at most `rows` lines.
fn wrapped(text: impl Into<String>, size: f32, col: Color32, width: f32, rows: usize) -> LayoutJob {
    let mut j = LayoutJob::simple(text.into(), font(size), col, width);
    j.wrap.max_rows = rows;
    j.wrap.break_anywhere = false;
    j
}

/// `s` without IP addresses in streamer mode (`on`).
fn hid(s: &str, on: bool) -> String {
    if on { streamer::hide_ips(s) } else { s.to_string() }
}

fn players_text(r: &Row) -> String {
    if r.up() { format!("{} / {}", r.clients, r.max_clients) } else { "-".into() }
}

/// The people icon and a count, right-aligned at `right`; returns the left edge.
fn players_at(p: &egui::Painter, right: f32, cy: f32, text: &str, size: f32, col: Color32) -> f32 {
    let t = p.text(pos2(right, cy), Align2::RIGHT_CENTER, text, font(size), col);
    theme::icon(p, Rect::from_center_size(pos2(t.left() - size * 0.75, cy), Vec2::splat(size)), Icon::Users, col);
    t.left() - size * 1.4
}

/// Opens an address in the browser (never in the demo).
fn open_url(url: &str) {
    if !url.is_empty() {
        let _ = std::process::Command::new("explorer.exe").arg(url).spawn();
    }
}

/// What a click in the server list or on a card asks for.
enum Act {
    Open(String),
    Join(String),
    Fav(String),
}

/// The top bar, the background and the toast.
impl App {
    /// The UI is drawn for 1080 points of height; the window's size zooms it (within limits).
    fn fit_zoom(&self, ctx: &egui::Context) {
        let native = ctx.native_pixels_per_point().unwrap_or(1.0);
        let px_h = ctx.content_rect().height() * ctx.pixels_per_point();
        let z = (px_h / native / DESIGN_H).clamp(0.7, 1.5);
        if (ctx.zoom_factor() - z).abs() > 0.005 {
            ctx.set_zoom_factor(z);
        }
    }

    fn paint_background(&self, p: &egui::Painter, r: Rect) {
        p.rect_filled(r, CornerRadius::ZERO, theme::BG);
        if let Some(t) = &self.bg {
            theme::cover(p, r, t, Color32::from_gray(172));
        }
        // Darker at the top and the bottom, as a vignette.
        p.rect_filled(r, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(10, 9, 18, 85));
        theme::gradient(p, Rect::from_min_max(r.min, pos2(r.right(), r.top() + 160.0)), [Color32::from_black_alpha(110), Color32::from_black_alpha(110), Color32::TRANSPARENT, Color32::TRANSPARENT]);
        theme::gradient(p, Rect::from_min_max(pos2(r.left(), r.bottom() - 220.0), r.max), [Color32::TRANSPARENT, Color32::TRANSPARENT, Color32::from_black_alpha(120), Color32::from_black_alpha(120)]);
    }

    fn top_bar(&mut self, ui: &mut egui::Ui, full: Rect) {
        let p = ui.painter().clone();
        let cy = full.top() + BAR_Y;
        let logo = Rect::from_center_size(pos2(full.left() + 44.0, cy), Vec2::splat(36.0));
        theme::logo(&p, logo);
        if ui.interact(logo, ui.scope_id().with("logo"), Sense::click()).on_hover_text("Home").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            self.set_page(Page::Home);
        }
        // Right: the close button, settings and saves, the counts.
        let close = Rect::from_center_size(pos2(full.right() - 65.0, cy), Vec2::splat(40.0));
        if theme::flat_button(ui, close, "close", Some(Icon::Cross), "", Some(glass_hi(215)), 16.0, true).on_hover_text("Close the launcher").clicked() {
            if self.dirty.is_some() {
                self.save_now();
            }
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let set = Rect::from_center_size(pos2(close.left() - 24.0 - 22.0, cy), Vec2::splat(44.0));
        let on = self.page == Page::Settings;
        if theme::flat_button(ui, set, "settings", Some(Icon::Settings), "", Some(if on { ACCENT } else { glass_hi(215) }), 18.0, true).on_hover_text("Settings").clicked() {
            self.set_page(if on { Page::Home } else { Page::Settings });
        }
        let sv = Rect::from_center_size(pos2(set.left() - 22.0 - 0.0 - 22.0 + 0.0, cy), Vec2::splat(44.0));
        let on = self.page == Page::Saves;
        if theme::flat_button(ui, sv, "saves", Some(Icon::Saves), "", Some(if on { ACCENT } else { glass_hi(215) }), 18.0, true).on_hover_text("Saves").clicked() {
            self.set_page(if on { Page::Home } else { Page::Saves });
        }
        let rows = self.all_rows();
        let up: Vec<&Row> = rows.iter().filter(|r| r.up()).collect();
        let players: u32 = up.iter().map(|r| u32::from(r.clients)).sum();
        let right = sv.left() - 30.0;
        players_at(&p, right, cy - 10.0, &players.to_string(), 14.0, DIM);
        let t = p.text(pos2(right, cy + 11.0), Align2::RIGHT_CENTER, up.len().to_string(), font(14.0), DIM);
        theme::icon(&p, Rect::from_center_size(pos2(t.left() - 11.0, cy + 11.0), Vec2::splat(13.0)), Icon::Servers, DIM);
        let counts_left = t.left().min(right - 60.0) - 30.0;
        if self.page.browsing() {
            self.list_bar(ui, full, counts_left);
        } else {
            // Home, Saves, Settings: text links.
            let mut x = full.left() + 110.0;
            for (label, url) in [("GitHub", SITE), ("Releases", RELEASES), ("Discord", DISCORD)] {
                let g = p.layout_no_wrap(label.to_string(), font(15.5), TEXT);
                let r = Rect::from_min_size(pos2(x - 8.0, cy - 16.0), vec2(g.size().x + 16.0, 32.0));
                let resp = ui.interact(r, ui.scope_id().with(("link", label)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                p.galley(pos2(x, cy - g.size().y / 2.0), g, if resp.hovered() { ACCENT_TEXT } else { TEXT });
                if resp.clicked() {
                    if self.demo.is_some() {
                        self.message = Some((format!("Demo mode: {label} is not opened."), CYAN));
                    } else if url.is_empty() {
                        self.message = Some(("No Discord invite yet: see the GitHub page.".into(), AMBER));
                    } else {
                        open_url(url);
                    }
                }
                x = r.right() + 46.0;
            }
        }
    }

    /// The server list's bar: the tabs, the search box, Filter and the sort.
    fn list_bar(&mut self, ui: &mut egui::Ui, full: Rect, right_limit: f32) {
        let p = ui.painter().clone();
        let cy = full.top() + BAR_Y;
        let mut x = full.left() + 131.0;
        for (page, ic, tip) in [(Page::Servers, Icon::List, "Servers"), (Page::History, Icon::History, "History"), (Page::Favourites, Icon::Heart, "Favourites")] {
            let r = Rect::from_center_size(pos2(x, cy), vec2(38.0, 40.0));
            let resp = ui.interact(r, ui.scope_id().with(("tab", tip)), Sense::click()).on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand);
            let on = self.page == page || (self.page == Page::Detail && self.back_to == page);
            theme::icon(&p, Rect::from_center_size(r.center(), Vec2::splat(18.0)), ic, if on || resp.hovered() { TEXT } else { DIM });
            if on {
                p.rect_filled(Rect::from_center_size(pos2(x, cy + 21.0), vec2(38.0, 2.0)), CornerRadius::ZERO, TEXT);
            }
            if resp.clicked() {
                self.set_page(page);
            }
            x += 41.0;
        }
        // Filter and sort sit at the list's right edge; the search box fills the rest.
        let list_right = list_columns(full).0.right();
        let sort = Rect::from_min_max(pos2(list_right - 42.0, cy - 20.0), pos2(list_right, cy + 20.0));
        let filter = Rect::from_min_max(pos2(sort.left() - 113.0, cy - 20.0), pos2(sort.left() - 1.0, cy + 20.0));
        let search = Rect::from_min_max(pos2(full.left() + 297.0, cy - 20.0), pos2((filter.left() - 24.0).min(right_limit), cy + 20.0));
        let f = &mut self.settings.filters;
        let direct = list::direct_text(&f.search).is_some();
        let masked = self.settings.streamer && (direct || streamer::hide_ips(&f.search) != f.search);
        let resp = input_box(ui, search, &mut f.search, "Search or type > and enter an IP address", masked, 17.0);
        let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if let Some(t) = list::direct_text(&self.settings.filters.search).map(str::to_string) {
            let valid = !t.is_empty() && self.joinable(&t);
            let hint = if t.is_empty() {
                "type an address or code, then Enter"
            } else if valid {
                "Enter: connect"
            } else {
                "not an address or code"
            };
            let g = p.layout_no_wrap(hint.into(), font(13.0), if valid { ACCENT_TEXT } else { DIM });
            p.galley(pos2(search.right() - 12.0 - g.size().x, cy - g.size().y / 2.0), g, DIM);
            if enter && valid {
                self.settings.filters.search.clear();
                if self.demo.is_none()
                    && let Some(k) = key_of(&t, self.settings.port)
                {
                    self.browser.ensure(&k);
                }
                self.connect_to(&t);
            }
        }
        let active = self.settings.filters.flags() != "" || !self.settings.filters.tags.is_empty() || self.source != Source::All;
        let fr = theme::flat_button(ui, filter, "filter", Some(Icon::Filter), "Filter", Some(ACCENT), 15.0, true);
        if active {
            p.circle_filled(filter.left_top() + vec2(3.0, 3.0), 4.0, ACCENT_TEXT);
        }
        if fr.clicked() {
            self.filter_open = !self.filter_open;
            self.sort_open = false;
        }
        let sr = theme::flat_button(ui, sort, "sort", Some(Icon::Sort), "", Some(glass_hi(215)), 16.0, true).on_hover_text("Sort");
        if sr.clicked() {
            self.sort_open = !self.sort_open;
            self.filter_open = false;
        }
    }

    /// The last message, at the bottom of the window for a few seconds.
    fn toast(&mut self, ui: &egui::Ui, full: Rect) {
        let Some((m, c)) = self.message.clone() else { return };
        if self.toast.as_ref().is_none_or(|(t, _)| *t != m) {
            self.toast = Some((m.clone(), Instant::now()));
        }
        let since = self.toast.as_ref().map_or(0.0, |(_, t)| t.elapsed().as_secs_f32());
        if self.connect.is_some() {
            return;
        }
        if since > 9.0 {
            // Gone: the same message again shows again.
            self.message = None;
            self.toast = None;
            return;
        }
        let a = if since > 8.0 { 9.0 - since } else { 1.0 };
        let text = self.scrub(&m);
        let p = ui.painter();
        let g = p.layout_job(single(text, 14.5, c, full.width() * 0.6));
        let r = Rect::from_center_size(pos2(full.center().x, full.bottom() - 70.0), g.size() + vec2(36.0, 20.0));
        p.rect_filled(r, CornerRadius::same(3), glass(240).gamma_multiply(a));
        p.rect_filled(Rect::from_min_size(r.min, vec2(3.0, r.height())), CornerRadius::ZERO, c.gamma_multiply(a));
        p.galley(r.min + vec2(18.0, 10.0), g, c);
    }

    /// Text as shown: in streamer mode without any address or code the launcher knows of.
    fn scrub(&self, s: &str) -> String {
        if !self.settings.streamer {
            return s.to_string();
        }
        let mut secrets: Vec<String> = Vec::new();
        for r in self.all_rows() {
            secrets.push(r.key.clone());
            secrets.extend(r.address.split_whitespace().map(str::to_string));
            secrets.extend(r.join_id.clone());
        }
        secrets.extend(self.settings.favourites.iter().chain(self.settings.recent.iter()).map(|s| s.target.clone()));
        secrets.push(self.direct.clone());
        secrets.push(self.rendezvous());
        if let Some(t) = list::direct_text(&self.settings.filters.search) {
            secrets.push(t.to_string());
        }
        if let Some(c) = &self.connect {
            secrets.push(c.key.clone());
            secrets.push(c.name.clone());
        }
        if let Some((k, _)) = &self.pending {
            secrets.push(k.clone());
        }
        let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        streamer::scrub(s, &refs)
    }
}

/// The server list's two columns (the list, the featured servers) under the top bar.
fn list_columns(full: Rect) -> (Rect, Rect) {
    let top = full.top() + TOP_H + 25.0;
    let bottom = full.bottom() - 50.0;
    let feat_w = (full.width() * 0.285).clamp(380.0, 560.0);
    let feat = Rect::from_min_max(pos2(full.right() - 48.0 - feat_w, top), pos2(full.right() - 48.0, bottom));
    let list = Rect::from_min_max(pos2(full.left() + 48.0, top), pos2(feat.left() - 13.0, bottom));
    (list, feat)
}

/// A server's icon: its initial on a tile of its own colour.
fn server_icon(p: &egui::Painter, r: Rect, title: &str, up: bool) {
    theme::initial_tile(p, r, title, (r.width() * 0.08).max(2.0));
    if !up {
        p.rect_filled(r, CornerRadius::same(2), Color32::from_black_alpha(150));
    }
}

/// One row of the server list (and Settings' preview): icon, name, description, tags, players.
fn paint_row(ui: &egui::Ui, rect: Rect, r: &Row, hovered: bool, streamer: bool, ours: u16) {
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(2), theme::row_fill(hovered));
    let s = r.shown(streamer);
    let up = r.up();
    let cy = rect.center().y;
    let verdict = r.verdict(ours);
    let mismatch = matches!(verdict, Verdict::Mismatch { .. });
    server_icon(p, Rect::from_center_size(pos2(rect.left() + 20.0, cy), Vec2::splat(26.0)), &s.title, up);
    // Right: players, then a lock.
    let pr = p.text(pos2(rect.right() - 16.0, cy), Align2::RIGHT_CENTER, players_text(r), font(15.0), if r.full() { AMBER } else { DIM });
    let mut right = pr.left() - 18.0;
    if r.password == Some(true) {
        theme::icon(p, Rect::from_center_size(pos2(right - 7.0, cy), Vec2::splat(14.0)), Icon::Lock, AMBER);
        right -= 26.0;
    }
    // Tags in a column from about two thirds of the row.
    let mut chips: Vec<(String, Color32)> = Vec::new();
    if let Verdict::Mismatch { server, .. } = verdict {
        chips.push((format!("protocol {server}"), RED));
    }
    if r.lan {
        chips.push(("LAN".into(), CYAN));
    }
    chips.extend(r.tags.iter().map(|t| (hid(t, streamer), theme::mix(DIM, TEXT, 0.4))));
    let col_left = rect.left() + rect.width() * 0.64;
    let mut x = col_left;
    let mut any = false;
    for (c, col) in chips.iter().take(4) {
        let w = theme::chip_width(p, c, 13.0);
        if x + w > right {
            break;
        }
        x += theme::chip_box(p, pos2(x, cy), c, 13.0, *col) + 6.0;
        any = true;
    }
    let text_right = if any { col_left - 14.0 } else { right - 14.0 };
    // The name in the accent, then the description in grey on the same line.
    let left = rect.left() + 45.0;
    let ng = p.layout_job(name_job(&s.name, 18.0, false, ((text_right - left) * 0.7).max(60.0), !up || mismatch, ACCENT_TEXT));
    let nw = ng.size().x;
    p.galley(pos2(left, cy - ng.size().y / 2.0), ng, TEXT);
    let second = match &r.state {
        Some(list::State::NoAnswer(w)) => hid(w, streamer),
        Some(list::State::NotAsked) => "room code: set a rendezvous service to ask it".into(),
        Some(list::State::Asking) if !up => "asking...".into(),
        _ => s.description.clone(),
    };
    let dx = left + nw + 12.0;
    if dx < text_right - 30.0 && !second.is_empty() {
        let g = p.layout_job(single(second, 15.0, DIM, text_right - dx));
        p.galley(pos2(dx, cy - g.size().y / 2.0), g, DIM);
    }
}

/// The server list pages.
impl App {
    fn list_page(&mut self, ui: &mut egui::Ui, full: Rect) {
        let (lr, fr) = list_columns(full);
        let rows = self.visible_rows();
        let total = self.page_rows().len();
        let streamer = self.settings.streamer;
        let ours = self.ours();
        let mut act = None;
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(lr));
        if rows.is_empty() {
            self.empty_state(&mut child, total);
        } else {
            egui::ScrollArea::vertical().id_salt("list").auto_shrink([false, false]).max_height(lr.height()).show(&mut child, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for r in &rows {
                    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_PITCH), Sense::click());
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    paint_row(ui, rect.shrink2(vec2(0.0, 1.0)), r, resp.hovered(), streamer, ours);
                    if resp.double_clicked() {
                        act = Some(Act::Join(r.key.clone()));
                    } else if resp.clicked() {
                        act = Some(Act::Open(r.key.clone()));
                    }
                    resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                }
            });
        }
        if let Some(a) = self.featured_column(ui, fr) {
            act = Some(a);
        }
        self.act(act);
        // The bottom line: how many are shown.
        let p = ui.painter();
        let shown = if rows.len() == total { format!("{total} servers") } else { format!("{} of {total} servers", rows.len()) };
        p.text(pos2(lr.left(), lr.bottom() + 25.0), Align2::LEFT_CENTER, shown, font(13.5), DIM);
    }

    fn act(&mut self, a: Option<Act>) {
        match a {
            Some(Act::Open(k)) => self.open_detail(&k),
            Some(Act::Join(k)) => {
                // A locked server needs its password: typed on its page, beside Connect.
                if self.password.is_empty() && self.row(&k).is_some_and(|r| r.password == Some(true)) {
                    self.open_detail(&k);
                    self.message = Some(("this server needs a password: type it beside Connect".into(), AMBER));
                    return;
                }
                self.selected = Some(k.clone());
                self.connect_to(&k);
            }
            Some(Act::Fav(k)) => self.toggle_favourite(&k),
            None => {}
        }
    }

    fn open_detail(&mut self, key: &str) {
        self.selected = Some(key.to_string());
        if self.page != Page::Detail {
            self.back_to = if self.page.lists() { self.page } else { Page::Servers };
            self.prev_home = self.page == Page::Home;
        }
        self.page = Page::Detail;
        self.filter_open = false;
        self.sort_open = false;
        if self.demo.is_none() {
            self.browser.ask(key, resolve(&self.rendezvous()), Instant::now());
        }
    }

    /// The servers shown big: those that answer, from the internet list, most players first.
    fn top_rows(&self) -> Vec<Row> {
        let mut rows: Vec<Row> = self.all_rows().into_iter().filter(|r| r.up() && !r.lan && !matches!(r.verdict(self.ours()), Verdict::Mismatch { .. })).collect();
        rows.sort_by(|a, b| b.clients.cmp(&a.clients).then_with(|| a.title().cmp(&b.title())));
        rows
    }

    /// The right-hand column of the list: featured servers.
    fn featured_column(&mut self, ui: &mut egui::Ui, r: Rect) -> Option<Act> {
        let p = ui.painter().clone();
        p.rect_filled(r, CornerRadius::same(3), glass(150));
        theme::star(&p, pos2(r.left() + 22.0, r.top() + 22.0), 8.0, true, ACCENT_TEXT, 1.5);
        p.text(pos2(r.left() + 42.0, r.top() + 22.0), Align2::LEFT_CENTER, "Featured servers", font(18.0), TEXT);
        let streamer = self.settings.streamer;
        let mut act = None;
        let mut y = r.top() + 46.0;
        for row in self.top_rows() {
            let card = Rect::from_min_size(pos2(r.left() + 12.0, y), vec2(r.width() - 24.0, 60.0));
            if card.bottom() > r.bottom() - 8.0 {
                break;
            }
            let resp = ui.interact(card, ui.scope_id().with(("feat", &row.key)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            p.rect_filled(card, CornerRadius::same(2), theme::row_fill(resp.hovered()));
            let s = row.shown(streamer);
            server_icon(&p, Rect::from_min_size(card.min + vec2(4.0, 6.0), Vec2::splat(48.0)), &s.title, true);
            let pr = p.text(pos2(card.right() - 16.0, card.center().y), Align2::RIGHT_CENTER, players_text(&row), font(15.0), DIM);
            let tx = card.left() + 64.0;
            let g = p.layout_job(name_job(&s.name, 18.0, false, pr.left() - tx - 16.0, false, TEXT));
            p.galley(pos2(tx, card.top() + 7.0), g, TEXT);
            let g = p.layout_job(single(s.description.clone(), 14.5, DIM, pr.left() - tx - 16.0));
            p.galley(pos2(tx, card.top() + 33.0), g, DIM);
            if resp.double_clicked() {
                act = Some(Act::Join(row.key.clone()));
            } else if resp.clicked() {
                act = Some(Act::Open(row.key.clone()));
            }
            y += 65.0;
        }
        act
    }

    fn empty_state(&mut self, ui: &mut egui::Ui, total: usize) {
        let r = ui.max_rect();
        ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(r.width(), 220.0)), CornerRadius::same(3), glass(170));
        ui.add_space(50.0);
        ui.vertical_centered(|ui| {
            let (head, body) = if total > 0 {
                ("No server matches", "Clear the search or the filters (Filter > the bin icons).".to_string())
            } else {
                match (self.page, self.source) {
                    (Page::Favourites, _) => ("No favourites yet", "Press the heart on a server to keep it here.".into()),
                    (Page::History, _) => ("Nothing played yet", "Servers you join show up here.".into()),
                    (_, Source::Lan) => ("No servers on your network", "A game that hosts (Host a server on Home) shows up here.".into()),
                    _ if self.master_error.is_some() => ("The internet list could not be read", self.master_error.clone().unwrap_or_default()),
                    _ if self.master_rx.is_some() => ("Reading the internet list...", "Servers show up as they answer.".into()),
                    _ => ("No servers listed right now", "Refresh in a moment, or host your own.".into()),
                }
            };
            ui.label(RichText::new(head).font(font(22.0)).color(TEXT));
            ui.add_space(6.0);
            ui.label(RichText::new(body).color(DIM).size(15.0));
            if total == 0 && self.page == Page::Servers && self.source != Source::Lan && self.master_error.is_some() {
                ui.add_space(14.0);
                let (b, _) = ui.allocate_exact_size(vec2(240.0, 40.0), Sense::hover());
                if theme::flat_button(ui, b, "retry-internet", Some(Icon::Globe), "Try again", Some(ACCENT), 15.0, true).clicked() {
                    self.read_master(true);
                }
            }
        });
    }

    /// The Filter menu under the Filter button: hide empty / full, which list, tags with counts.
    fn filter_menu(&mut self, ctx: &egui::Context, full: Rect) {
        if !self.filter_open || !self.page.lists() {
            return;
        }
        let (lr, _) = list_columns(full);
        let w = 318.0;
        let top = full.top() + BAR_Y + 20.0 + 8.0;
        let rect = Rect::from_min_max(pos2(lr.right() - 42.0 - w, top), pos2(lr.right() - 42.0, full.bottom() - 60.0));
        let all = self.all_rows();
        let page_rows = self.page_rows();
        let counts = list::tag_counts(&page_rows);
        let mut changed = false;
        let source_before = self.source;
        let mut clicked_inside = false;
        egui::Area::new(egui::Id::unique("filter-menu")).order(egui::Order::Foreground).fixed_pos(rect.min).show(ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(rect.size(), Sense::click());
            clicked_inside = resp.clicked();
            let p = ui.painter().clone();
            p.rect_filled(r, CornerRadius::same(3), Color32::from_rgba_unmultiplied(38, 38, 48, 248));
            p.text(pos2(r.center().x, r.top() + 30.0), Align2::CENTER_CENTER, "FILTER", font(18.0), DIM);
            let f = &mut self.settings.filters;
            let boxes = [(&mut f.hide_empty, "Hide Empty"), (&mut f.hide_full, "Hide Full"), (&mut f.hide_password, "Hide Locked"), (&mut f.same_protocol, "Same Protocol")];
            let bw = (r.width() - 12.0 * 3.0) / 2.0;
            for (i, (on, label)) in boxes.into_iter().enumerate() {
                let b = Rect::from_min_size(pos2(r.left() + 12.0 + (i % 2) as f32 * (bw + 12.0), r.top() + 64.0 + (i / 2) as f32 * 48.0), vec2(bw, 40.0));
                let br = ui.interact(b, ui.scope_id().with(("fbox", label)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                p.rect(b, CornerRadius::same(3), if br.hovered() { glass_hi(255) } else { Color32::from_rgba_unmultiplied(30, 30, 40, 255) }, Stroke::new(1.0, Color32::from_white_alpha(60)), StrokeKind::Inside);
                let cb = Rect::from_center_size(pos2(b.left() + 20.0, b.center().y), Vec2::splat(14.0));
                p.rect_stroke(cb, CornerRadius::same(2), Stroke::new(1.5, TEXT), StrokeKind::Inside);
                if *on {
                    p.rect_filled(cb, CornerRadius::same(2), ACCENT);
                    theme::icon(&p, cb.shrink(1.0), Icon::Check, Color32::WHITE);
                }
                p.text(pos2(cb.right() + 10.0, b.center().y), Align2::LEFT_CENTER, label, font(15.0), TEXT);
                if br.clicked() {
                    *on = !*on;
                    changed = true;
                }
            }
            // Which list (as the menu's first section).
            let mut y = r.top() + 64.0 + 2.0 * 48.0 + 12.0;
            p.line_segment([pos2(r.left(), y), pos2(r.right(), y)], Stroke::new(1.0, Color32::from_white_alpha(25)));
            y += 22.0;
            p.text(pos2(r.left() + 12.0, y), Align2::LEFT_CENTER, "Servers", font(15.0), DIM);
            let reset = Rect::from_center_size(pos2(r.right() - 22.0, y), Vec2::splat(22.0));
            let rr = ui.interact(reset, ui.scope_id().with("src-reset"), Sense::click()).on_hover_text("All servers");
            theme::icon(&p, reset.shrink(3.0), Icon::Trash, if rr.hovered() { TEXT } else { DIM });
            if rr.clicked() && self.source != Source::All {
                self.source = Source::All;
                changed = true;
            }
            y += 20.0;
            let n = |f: &dyn Fn(&Row) -> bool| all.iter().filter(|r| f(r)).count();
            for (src, label, count) in [(Source::All, "All servers", all.len()), (Source::Internet, "Internet", n(&|r| r.public)), (Source::Lan, "LAN", n(&|r| r.lan))] {
                let row = Rect::from_min_size(pos2(r.left(), y), vec2(r.width(), 30.0));
                let resp = ui.interact(row, ui.scope_id().with(("src", label)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                let on = self.source == src;
                if on {
                    p.rect_filled(row, CornerRadius::ZERO, PICKED);
                } else if resp.hovered() {
                    p.rect_filled(row, CornerRadius::ZERO, Color32::from_white_alpha(12));
                }
                let ic = match src {
                    Source::All => Icon::Servers,
                    Source::Internet => Icon::Globe,
                    Source::Lan => Icon::Lan,
                };
                theme::icon(&p, Rect::from_center_size(pos2(r.left() + 22.0, row.center().y), Vec2::splat(15.0)), ic, TEXT);
                p.text(pos2(r.left() + 42.0, row.center().y), Align2::LEFT_CENTER, label, font(15.0), TEXT);
                p.text(pos2(r.right() - 12.0, row.center().y), Align2::RIGHT_CENTER, count.to_string(), font(14.5), if on { TEXT } else { DIM });
                if resp.clicked() && !on {
                    self.source = src;
                    changed = true;
                }
                y += 30.0;
            }
            y += 10.0;
            p.line_segment([pos2(r.left(), y), pos2(r.right(), y)], Stroke::new(1.0, Color32::from_white_alpha(25)));
            y += 22.0;
            p.text(pos2(r.left() + 12.0, y), Align2::LEFT_CENTER, "Tags", font(15.0), DIM);
            let clear = Rect::from_center_size(pos2(r.right() - 22.0, y), Vec2::splat(22.0));
            let cr = ui.interact(clear, ui.scope_id().with("tags-clear"), Sense::click()).on_hover_text("No tag filter");
            theme::icon(&p, clear.shrink(3.0), Icon::Trash, if cr.hovered() { TEXT } else { DIM });
            if cr.clicked() && !self.settings.filters.tags.is_empty() {
                self.settings.filters.tags.clear();
                changed = true;
            }
            y += 20.0;
            let tags_rect = Rect::from_min_max(pos2(r.left(), y), pos2(r.right(), r.bottom() - 6.0));
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(tags_rect));
            egui::ScrollArea::vertical().id_salt("tags").auto_shrink([false, false]).max_height(tags_rect.height()).show(&mut child, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if counts.is_empty() {
                    ui.add_space(8.0);
                    ui.label(RichText::new("   No server here has tags.").color(DIM));
                }
                for (tag, count) in &counts {
                    let (row, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
                    let on = self.settings.filters.has_tag(tag);
                    let p = ui.painter();
                    if on {
                        p.rect_filled(row, CornerRadius::ZERO, PICKED);
                    } else if resp.hovered() {
                        p.rect_filled(row, CornerRadius::ZERO, Color32::from_white_alpha(12));
                    }
                    p.text(pos2(row.left() + 12.0, row.center().y), Align2::LEFT_CENTER, tag, font(15.0), TEXT);
                    p.text(pos2(row.right() - 12.0, row.center().y), Align2::RIGHT_CENTER, count.to_string(), font(14.5), if on { TEXT } else { DIM });
                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        self.settings.filters.toggle_tag(tag);
                        changed = true;
                    }
                }
            });
        });
        // A click outside (but not on the Filter button, which toggles it) closes it.
        let outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !rect.contains(p) && !Rect::from_min_max(pos2(lr.right() - 160.0, full.top()), pos2(lr.right(), full.top() + TOP_H)).contains(p)));
        let _ = clicked_inside;
        if outside {
            self.filter_open = false;
        }
        if changed {
            self.remember_tab();
            self.changed();
            if self.demo.is_none() && self.source != source_before && self.source != Source::Lan {
                self.refresh();
            }
        }
    }

    /// The sort menu under the sort button.
    fn sort_menu(&mut self, ctx: &egui::Context, full: Rect) {
        if !self.sort_open || !self.page.lists() {
            return;
        }
        let (lr, _) = list_columns(full);
        let rect = Rect::from_min_size(pos2(lr.right() - 200.0, full.top() + BAR_Y + 28.0), vec2(200.0, 3.0 * 36.0 + 16.0));
        let mut pick = None;
        egui::Area::new(egui::Id::unique("sort-menu")).order(egui::Order::Foreground).fixed_pos(rect.min).show(ctx, |ui| {
            let (r, _) = ui.allocate_exact_size(rect.size(), Sense::click());
            let p = ui.painter().clone();
            p.rect_filled(r, CornerRadius::same(3), Color32::from_rgba_unmultiplied(38, 38, 48, 248));
            for (i, (s, label)) in [(SortBy::Players, "Most players"), (SortBy::Ping, "Lowest ping"), (SortBy::Name, "Name")].into_iter().enumerate() {
                let row = Rect::from_min_size(pos2(r.left(), r.top() + 8.0 + i as f32 * 36.0), vec2(r.width(), 36.0));
                let resp = ui.interact(row, ui.scope_id().with(("sort", label)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                let on = self.settings.filters.sort == s;
                if resp.hovered() {
                    p.rect_filled(row, CornerRadius::ZERO, Color32::from_white_alpha(12));
                }
                if on {
                    theme::icon(&p, Rect::from_center_size(pos2(row.left() + 20.0, row.center().y), Vec2::splat(14.0)), Icon::Check, ACCENT_TEXT);
                }
                p.text(pos2(row.left() + 38.0, row.center().y), Align2::LEFT_CENTER, label, font(15.0), TEXT);
                if resp.clicked() {
                    pick = Some(s);
                }
            }
        });
        let outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !rect.contains(p) && !Rect::from_min_max(pos2(lr.right() - 44.0, full.top()), pos2(lr.right(), full.top() + TOP_H)).contains(p)));
        if let Some(s) = pick {
            self.settings.filters.sort = s;
            self.sort_open = false;
            self.changed();
        } else if outside {
            self.sort_open = false;
        }
    }
}

/// A server's page.
impl App {
    fn detail_page(&mut self, ui: &mut egui::Ui, full: Rect) {
        let Some(key) = self.selected.clone() else {
            self.page = self.back_to;
            return;
        };
        let Some(r) = self.row(&key) else {
            self.page = self.back_to;
            return;
        };
        let streamer = self.settings.streamer;
        let s = r.shown(streamer);
        let p = ui.painter().clone();
        let margin = (full.width() * 0.09).clamp(48.0, 220.0);
        let col = Rect::from_min_max(pos2(full.left() + margin, full.top() + TOP_H + 4.0), pos2(full.right() - margin, full.bottom() - 40.0));
        // Back, favourite, refresh.
        let mut x = col.left();
        let fav_fill = if r.favourite { Some(ACCENT) } else { None };
        for (id, ic, tip) in [("back", Icon::Back, "Back"), ("fav", if r.favourite { Icon::HeartFilled } else { Icon::Heart }, "Favourite"), ("refresh", Icon::Refresh, "Refresh")] {
            let b = Rect::from_min_size(pos2(x, col.top()), vec2(44.0, 36.0));
            let fill = if id == "fav" { fav_fill.or(Some(glass_hi(215))) } else { Some(glass_hi(215)) };
            if theme::flat_button(ui, b, ("detail", id), Some(ic), "", fill, 16.0, true).on_hover_text(tip).clicked() {
                match id {
                    "back" => {
                        self.page = if self.prev_home { Page::Home } else { self.back_to };
                    }
                    "fav" => self.toggle_favourite(&key),
                    _ => {
                        if self.demo.is_none() {
                            self.browser.ask(&key, resolve(&self.rendezvous()), Instant::now());
                        }
                    }
                }
            }
            x = b.right() + 8.0;
        }
        // A banner: the server's colour, faded (an image when servers send one).
        let banner = Rect::from_min_size(pos2(col.left(), col.top() + 50.0), vec2(col.width(), 96.0));
        p.rect_filled(banner, CornerRadius::same(3), glass(200));
        let hue = theme::hue_of(&s.title);
        theme::gradient(&p, banner.shrink(1.0), [hue.gamma_multiply(0.16), hue.gamma_multiply(0.04), Color32::TRANSPARENT, hue.gamma_multiply(0.06)]);
        // Header: icon, name, description, Connect, the join code, players.
        let head = Rect::from_min_max(pos2(col.left(), banner.bottom()), pos2(col.right(), banner.bottom() + 150.0));
        p.rect_filled(head, CornerRadius::same(3), glass(200));
        let icon = Rect::from_min_size(pos2(head.left() + 20.0, head.top() + 20.0), Vec2::splat(110.0));
        server_icon(&p, icon, &s.title, r.up());
        let tx = icon.right() + 22.0;
        let up = r.up();
        let players = p.text(pos2(head.right() - 22.0, head.top() + 36.0), Align2::RIGHT_CENTER, players_text(&r), font(16.0), DIM);
        theme::icon(&p, Rect::from_center_size(pos2(players.left() - 14.0, players.center().y), Vec2::splat(16.0)), Icon::Users, DIM);
        let ng = p.layout_job(name_job(&s.name, 32.0, false, players.left() - 40.0 - tx, !up, TEXT));
        p.galley(pos2(tx, head.top() + 18.0), ng, TEXT);
        if !s.description.is_empty() {
            let g = p.layout_job(single(s.description.clone(), 15.5, DIM, head.right() - 22.0 - tx));
            p.galley(pos2(tx, head.top() + 64.0), g, DIM);
        }
        let v = r.verdict(self.ours());
        let blocked = self.blocked();
        let can = blocked.is_none() && !matches!(v, Verdict::Mismatch { .. });
        let cy = head.top() + 112.0;
        let cb = Rect::from_min_size(pos2(tx, cy - 18.0), vec2(130.0, 36.0));
        let resp = ui.interact(cb, ui.scope_id().with("detail-connect"), if can { Sense::click() } else { Sense::hover() });
        p.rect(cb, CornerRadius::same(3), if resp.hovered() && can { ACCENT } else { Color32::TRANSPARENT }, Stroke::new(1.5, if can { ACCENT_TEXT } else { FAINT }), StrokeKind::Inside);
        p.text(cb.center(), Align2::CENTER_CENTER, "CONNECT", bold_font(14.5), if !can { FAINT } else if resp.hovered() { Color32::WHITE } else { ACCENT_TEXT });
        let resp = match (&blocked, v) {
            (Some(b), _) => resp.on_hover_text(b.clone()),
            (None, Verdict::Mismatch { .. }) => resp.on_hover_text("protocol mismatch"),
            _ => resp.on_hover_cursor(egui::CursorIcon::PointingHand),
        };
        let mut x = cb.right() + 18.0;
        if r.password == Some(true) {
            let pw = Rect::from_min_size(pos2(x, cy - 18.0), vec2(220.0, 36.0));
            input_box(ui, pw, &mut self.password, "Server password", true, 15.0);
            x = pw.right() + 18.0;
        }
        if resp.clicked() && can {
            self.connect_to(&key);
        }
        // The join code (an address or a room code), with Copy.
        theme::icon(&p, Rect::from_center_size(pos2(x + 8.0, cy), Vec2::splat(16.0)), Icon::Link, DIM);
        let code = streamer::target(&key, streamer);
        let t = p.text(pos2(x + 24.0, cy), Align2::LEFT_CENTER, &code, font(15.5), if streamer { DIM } else { TEXT });
        let copy = Rect::from_min_size(pos2(t.right() + 12.0, cy - 14.0), vec2(64.0, 28.0));
        let tip = if streamer { "Copy the address or room code (it is not shown: streamer mode)" } else { "Copy the address or room code" };
        if theme::flat_button(ui, copy, "copy", None, "Copy", None, 13.5, true).on_hover_text(tip).clicked() {
            ui.ctx().copy_text(key.clone());
            self.message = Some((if streamer { "copied (not shown: streamer mode)".into() } else { format!("copied {key}") }, GREEN));
        }
        if let (Some(id), Ok(m)) = (r.join_id.clone(), self.master()) {
            let link = Rect::from_min_size(pos2(copy.right() + 8.0, cy - 14.0), vec2(96.0, 28.0));
            if theme::flat_button(ui, link, "copy-link", None, "Copy link", None, 13.5, true).on_hover_text("Copy the server's join link (it opens the vimp launcher)").clicked() {
                ui.ctx().copy_text(vimp_proto::master::join_url(&m, &id));
                self.message = Some(("copied the join link".into(), GREEN));
            }
        }
        let mut y = head.bottom() + 12.0;
        if let Verdict::Mismatch { server, ours } = v {
            let g = p.layout_job(single(update::mismatch_advice(server, ours, self.latest_protocol()), 14.0, RED, col.width()));
            p.galley(pos2(col.left(), y), g, RED);
            y += 26.0;
        }
        // Details as chips: label, value.
        let found = [r.public.then_some("internet list"), r.lan.then_some("LAN"), r.favourite.then_some("favourite")].into_iter().flatten().collect::<Vec<_>>().join(", ");
        let ping = match (up, r.ping_ms) {
            (true, Some(ms)) => format!("{ms} ms"),
            _ => "-".into(),
        };
        let chips = [
            ("Game type", if r.gametype.is_empty() { "-".to_string() } else { r.gametype.clone() }),
            ("Ping", ping),
            ("Protocol", r.protocol.map_or("unknown".into(), |p| if p == self.ours() { format!("{p} (yours)") } else { format!("{p} (yours {})", self.ours()) })),
            ("Build", if r.version.is_empty() { "unknown".into() } else { format!("vimp {}", r.version) }),
            ("Password", match r.password {
                Some(true) => "yes".into(),
                Some(false) => "no".into(),
                None => "unknown".into(),
            }),
            ("Found", found),
            ("Tags", r.tags.join(", ")),
        ];
        let chips = chips.map(|(k, v)| (k, hid(&v, streamer)));
        let mut x = col.left();
        let ch = 28.0;
        for (k, val) in chips.iter().filter(|(_, v)| !v.is_empty()) {
            let kg = p.layout_no_wrap(k.to_string(), font(13.5), DIM);
            let vg = p.layout_no_wrap(val.clone(), font(13.5), TEXT);
            let w = kg.size().x + vg.size().x + 30.0;
            if x + w > col.right() {
                x = col.left();
                y += ch + 6.0;
            }
            let cr = Rect::from_min_size(pos2(x, y), vec2(w, ch));
            p.rect_filled(cr, CornerRadius::same(2), glass(215));
            p.galley(pos2(cr.left() + 10.0, cr.center().y - kg.size().y / 2.0), kg.clone(), DIM);
            p.galley(pos2(cr.left() + 20.0 + kg.size().x, cr.center().y - vg.size().y / 2.0), vg, TEXT);
            x = cr.right() + 6.0;
        }
        y += ch + 16.0;
        // Resources and players.
        let bw = (col.width() - 12.0) / 2.0;
        let h = chip_flow_height(&p, bw, &r.mods).max(chip_flow_height(&p, bw, &r.players) + 30.0).clamp(140.0, (col.bottom() - y).max(140.0));
        let left = Rect::from_min_size(pos2(col.left(), y), vec2(bw, h));
        let right = Rect::from_min_size(pos2(left.right() + 12.0, y), vec2(bw, h));
        let more = usize::from(r.clients).saturating_sub(r.players.len());
        let players_empty = if !up {
            "Not answering."
        } else if r.clients == 0 {
            "Nobody is playing right now."
        } else {
            "This server does not list its players."
        };
        let mods: Vec<String> = r.mods.iter().map(|m| hid(m, streamer)).collect();
        let names: Vec<String> = r.players.iter().map(|m| hid(m, streamer)).collect();
        chip_box_panel(ui, left, &format!("RESOURCES ({})", mods.len()), &mods, "This server lists no resources.", None);
        let count = if up { r.clients.to_string() } else { "-".into() };
        chip_box_panel(ui, right, &format!("PLAYERS ({count})"), &names, players_empty, (more > 0).then(|| format!("and {more} more")));
    }
}

/// How tall [`chip_box_panel`] is for `items` in a box `w` wide.
fn chip_flow_height(p: &egui::Painter, w: f32, items: &[String]) -> f32 {
    let mut x = 16.0;
    let mut y = 56.0;
    for it in items {
        let cw = theme::chip_width(p, it, 14.0);
        if x + cw > w - 16.0 {
            x = 16.0;
            y += 32.0;
        }
        x += cw + 6.0;
    }
    y + 30.0
}

/// A box with a heading and chips (a server's resources, its players).
fn chip_box_panel(ui: &mut egui::Ui, r: Rect, title: &str, items: &[String], empty: &str, more: Option<String>) {
    let p = ui.painter().clone();
    p.rect_filled(r, CornerRadius::same(3), glass(200));
    p.text(pos2(r.left() + 16.0, r.top() + 22.0), Align2::LEFT_CENTER, title, bold_font(15.0), DIM);
    let mut x = r.left() + 16.0;
    let mut y = r.top() + 56.0;
    if items.is_empty() {
        p.text(pos2(x, y), Align2::LEFT_CENTER, empty, font(14.5), FAINT);
        return;
    }
    for it in items {
        let w = theme::chip_width(&p, it, 14.0);
        if x + w > r.right() - 16.0 {
            x = r.left() + 16.0;
            y += 32.0;
        }
        if y > r.bottom() - 16.0 {
            break;
        }
        x += theme::chip_box(&p, pos2(x, y), it, 14.0, TEXT) + 6.0;
    }
    if let Some(m) = more {
        p.text(pos2(r.left() + 16.0, y + 32.0), Align2::LEFT_CENTER, m, font(13.5), DIM);
    }
}

/// Home.
impl App {
    fn home(&mut self, ui: &mut egui::Ui, full: Rect) {
        let p = ui.painter().clone();
        let streamer = self.settings.streamer;
        let feed_w = (full.width() * 0.235).clamp(340.0, 470.0);
        let feed = Rect::from_min_max(pos2(full.right() - 45.0 - feed_w, full.top() + 108.0), pos2(full.right() - 45.0, full.bottom() - 46.0));
        let lb = Rect::from_min_max(pos2(full.left() + 18.0, full.top() + 108.0), pos2(feed.left() - 36.0, full.bottom() - 46.0));
        let mut act = None;
        // Row 1: Play, the last server, three buttons.
        let row_h = 158.0;
        let play = Rect::from_min_size(lb.min, vec2(lb.width() * 0.417, row_h));
        let last = Rect::from_min_size(pos2(play.right() + 15.0, lb.top()), vec2(lb.width() * 0.3125, row_h));
        let btns = Rect::from_min_max(pos2(last.right() + 18.0, lb.top()), pos2(lb.right(), lb.top() + row_h));
        let rows = self.all_rows();
        let up = rows.iter().filter(|r| r.up()).count();
        let pr = ui.interact(play, ui.scope_id().with("play"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        p.rect_filled(play, CornerRadius::same(3), glass(if pr.hovered() { 235 } else { 210 }));
        theme::gradient(&p, play, [ACCENT.gamma_multiply(0.10), Color32::TRANSPARENT, Color32::TRANSPARENT, ACCENT.gamma_multiply(0.05)]);
        if pr.hovered() {
            p.rect_stroke(play, CornerRadius::same(3), Stroke::new(2.0, ACCENT), StrokeKind::Inside);
        }
        theme::icon(&p, Rect::from_center_size(play.min + vec2(39.0, 39.0), Vec2::splat(20.0)), Icon::Play, TEXT);
        p.text(play.min + vec2(78.0, 39.0), Align2::LEFT_CENTER, "Play", bold_font(30.0), ACCENT_TEXT);
        p.text(play.min + vec2(78.0, 73.0), Align2::LEFT_CENTER, format!("Browse {} servers", fmt_count(up)), font(15.0), DIM);
        if pr.clicked() {
            self.set_page(Page::Servers);
        }
        // The last server joined.
        p.rect_filled(last, CornerRadius::same(3), glass(210));
        p.text(last.min + vec2(17.0, 20.0), Align2::LEFT_CENTER, "Last connected server", font(14.0), DIM);
        let recent = self.settings.recent.iter().find_map(|s| self.row(&s.target));
        match &recent {
            Some(r) => {
                let s = r.shown(streamer);
                let ic = Rect::from_min_size(last.min + vec2(17.0, 39.0), Vec2::splat(58.0));
                server_icon(&p, ic, &s.title, r.up());
                let g = p.layout_job(name_job(&s.name, 22.0, false, last.right() - ic.right() - 30.0, !r.up(), TEXT));
                p.galley(pos2(ic.right() + 13.0, ic.top() + 4.0), g, TEXT);
                let d = if r.up() { s.description.clone() } else { "not answering".into() };
                let g = p.layout_job(single(d, 15.0, DIM, last.right() - ic.right() - 30.0));
                p.galley(pos2(ic.right() + 13.0, ic.top() + 36.0), g, DIM);
                let by = last.top() + 128.0;
                theme::icon(&p, Rect::from_center_size(pos2(last.left() + 25.0, by), Vec2::splat(15.0)), Icon::Users, DIM);
                p.text(pos2(last.left() + 40.0, by), Align2::LEFT_CENTER, players_text(r), font(15.0), DIM);
                let cn = Rect::from_min_size(pos2(last.right() - 96.0, by - 16.0), vec2(82.0, 32.0));
                let cr = ui.interact(cn, ui.scope_id().with("last-connect"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                p.text(cn.center(), Align2::CENTER_CENTER, "Connect", font(15.5), if cr.hovered() { ACCENT_TEXT } else { TEXT });
                let hr = Rect::from_center_size(pos2(cn.left() - 26.0, by), Vec2::splat(26.0));
                let hresp = ui.interact(hr, ui.scope_id().with("last-fav"), Sense::click()).on_hover_text(if r.favourite { "Remove from favourites" } else { "Favourite" });
                theme::heart(&p, hr.center(), 8.5, r.favourite, if r.favourite { ACCENT_TEXT } else if hresp.hovered() { TEXT } else { DIM }, 1.5);
                let body = ui.interact(Rect::from_min_max(last.min + vec2(0.0, 30.0), pos2(last.right(), by - 18.0)), ui.scope_id().with("last-open"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                if cr.clicked() {
                    act = Some(Act::Join(r.key.clone()));
                } else if hresp.clicked() {
                    act = Some(Act::Fav(r.key.clone()));
                } else if body.clicked() {
                    act = Some(Act::Open(r.key.clone()));
                }
            }
            None => {
                p.text(last.min + vec2(17.0, 70.0), Align2::LEFT_CENTER, "None yet", font(22.0), TEXT);
                p.text(last.min + vec2(17.0, 102.0), Align2::LEFT_CENTER, "Servers you join show up here.", font(15.0), DIM);
            }
        }
        // Favourites, History, Direct connect.
        let bh = (row_h - 2.0 * 8.0) / 3.0;
        for (i, (ic, label)) in [(Icon::Heart, "Favourites"), (Icon::History, "History"), (Icon::Link, "Direct connect")].into_iter().enumerate() {
            let b = Rect::from_min_size(pos2(btns.left(), btns.top() + i as f32 * (bh + 8.0)), vec2(btns.width(), bh));
            let resp = ui.interact(b, ui.scope_id().with(("hbtn", label)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            p.rect_filled(b, CornerRadius::same(3), if resp.hovered() { glass_hi(235) } else { glass_hi(185) });
            theme::icon(&p, Rect::from_center_size(pos2(b.left() + 26.0, b.center().y), Vec2::splat(15.0)), ic, DIM);
            p.text(pos2(b.left() + 44.0, b.center().y), Align2::LEFT_CENTER, label, font(15.5), TEXT);
            if resp.clicked() {
                match i {
                    0 => self.set_page(Page::Favourites),
                    1 => self.set_page(Page::History),
                    _ => self.direct_open = true,
                }
            }
        }
        // Top servers: the big card, and the strip that picks it.
        let tops: Vec<Row> = self.top_rows().into_iter().take(10).collect();
        let label_y = lb.top() + row_h + 45.0;
        p.text(pos2(lb.left(), label_y), Align2::LEFT_CENTER, "Top servers", font(18.0), DIM);
        let bottom_btn_h = 41.0;
        let feat_h = 110.0;
        let feat_top = lb.bottom() - bottom_btn_h - 25.0 - feat_h;
        let hero_top = label_y + 21.0;
        let strip_h = 48.0;
        let hero_h = (feat_top - 40.0 - strip_h - 13.0 - hero_top).clamp(220.0, 341.0);
        let hero = Rect::from_min_size(pos2(lb.left(), hero_top), vec2(lb.width(), hero_h));
        if !tops.is_empty() {
            if self.hero_at.elapsed() > Duration::from_secs(12) && self.shot.is_none() {
                self.hero = (self.hero + 1) % tops.len();
                self.hero_at = Instant::now();
            }
            let i = self.hero.min(tops.len() - 1);
            if let Some(a) = self.hero_card(ui, hero, &tops[i]) {
                act = Some(a);
            }
            // The strip: the shown server's name, then one tile per top server.
            let strip = Rect::from_min_size(pos2(lb.left(), hero.bottom() + 13.0), vec2(lb.width(), strip_h));
            let wide = Rect::from_min_size(strip.min, vec2(lb.width() * 0.443, strip_h));
            p.rect_stroke(wide, CornerRadius::same(3), Stroke::new(1.0, Color32::from_white_alpha(70)), StrokeKind::Inside);
            p.rect_filled(wide, CornerRadius::same(3), glass_hi(150));
            let s = tops[i].shown(streamer);
            server_icon(&p, Rect::from_center_size(pos2(wide.left() + 23.0, wide.center().y), Vec2::splat(24.0)), &s.title, true);
            let g = p.layout_job(name_job(&s.name, 18.0, false, wide.width() - 60.0, false, TEXT));
            p.galley(pos2(wide.left() + 47.0, wide.center().y - g.size().y / 2.0), g, TEXT);
            let tile_w = 70.0;
            let pitch = 83.0;
            let mut x = wide.right() + 14.0;
            for (k, t) in tops.iter().enumerate() {
                if x + tile_w > strip.right() + 1.0 {
                    break;
                }
                let tr = Rect::from_min_size(pos2(x, strip.top()), vec2(tile_w, strip_h));
                let resp = ui.interact(tr, ui.scope_id().with(("tile", k)), Sense::click()).on_hover_text(t.shown(streamer).title).on_hover_cursor(egui::CursorIcon::PointingHand);
                p.rect_filled(tr, CornerRadius::same(3), if k == i { glass_hi(235) } else if resp.hovered() { glass_hi(200) } else { glass(170) });
                server_icon(&p, Rect::from_center_size(tr.center(), Vec2::splat(28.0)), &t.shown(streamer).title, true);
                if resp.hovered() || resp.clicked() {
                    self.hero = k;
                    self.hero_at = Instant::now();
                }
                x += pitch;
            }
        }
        // Featured server and Host a server.
        let fr = Rect::from_min_size(pos2(lb.left(), feat_top), vec2(lb.width() * 0.42, feat_h));
        if let Some(f) = tops.get(tops.len().saturating_sub(1).min(9)).filter(|_| tops.len() > 1).or(tops.first()) {
            let f = f.clone();
            let resp = ui.interact(fr, ui.scope_id().with("featured"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            p.rect_filled(fr, CornerRadius::same(3), glass(if resp.hovered() { 225 } else { 190 }));
            p.text(fr.min + vec2(12.0, 18.0), Align2::LEFT_CENTER, "Featured server", font(14.0), DIM);
            let s = f.shown(streamer);
            let ic = Rect::from_min_size(fr.min + vec2(12.0, 38.0), Vec2::splat(58.0));
            server_icon(&p, ic, &s.title, true);
            let right = players_at(&p, fr.right() - 12.0, ic.top() + 46.0, &players_text(&f), 15.0, DIM);
            let g = p.layout_job(name_job(&s.name, 22.0, false, fr.right() - ic.right() - 30.0, false, TEXT));
            p.galley(pos2(ic.right() + 14.0, ic.top() + 2.0), g, TEXT);
            let tags = if f.tags.is_empty() { s.description.clone() } else { f.tags.join(" \u{2022} ") };
            let g = p.layout_job(single(tags, 15.0, DIM, right - ic.right() - 24.0));
            p.galley(pos2(ic.right() + 14.0, ic.top() + 36.0), g, DIM);
            if resp.double_clicked() {
                act = Some(Act::Join(f.key.clone()));
            } else if resp.clicked() {
                act = Some(Act::Open(f.key.clone()));
            }
        }
        let hr = Rect::from_min_max(pos2(lb.right() - lb.width() * 0.33, feat_top), pos2(lb.right(), feat_top + feat_h));
        let blocked = self.blocked();
        let resp = ui.interact(hr, ui.scope_id().with("host"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let resp = match &blocked {
            Some(b) => resp.on_hover_text(b.clone()),
            None => resp.on_hover_text(format!("Others need UDP {} open, or a room code through the rendezvous service.", self.settings.port)),
        };
        p.rect_filled(hr, CornerRadius::same(3), glass(if resp.hovered() { 200 } else { 120 }));
        let ib = Rect::from_center_size(pos2(hr.left() + 58.0, hr.center().y), Vec2::splat(46.0));
        p.rect_filled(ib, CornerRadius::same(3), glass_hi(150));
        theme::icon(&p, ib.shrink(12.0), Icon::Host, TEXT);
        p.text(pos2(hr.left() + 105.0, hr.center().y - 12.0), Align2::LEFT_CENTER, "Host a server", font(22.0), TEXT);
        let g = p.layout_job(single(format!("Start the game hosting on UDP {}; friends find it on the LAN or Internet tab.", self.settings.port), 14.5, DIM, hr.right() - hr.left() - 120.0));
        p.galley(pos2(hr.left() + 105.0, hr.center().y + 8.0), g, DIM);
        if resp.clicked() && blocked.is_none() {
            self.host();
        }
        // The small buttons at the bottom.
        let by = lb.bottom() - bottom_btn_h;
        let mut x = lb.left();
        for (ic, label, w) in [(Icon::Story, "Story mode", 140.0), (Icon::Saves, "Saves", 112.0), (Icon::Host, "Two games", 140.0)] {
            let b = Rect::from_min_size(pos2(x, by), vec2(w, bottom_btn_h));
            let r = theme::flat_button(ui, b, ("bottom", label), Some(ic), label, None, 15.0, true);
            let r = match label {
                "Story mode" => r.on_hover_text("Start the game offline: online play starts here (Connect or Host a server)"),
                "Two games" => r.on_hover_text("Test with yourself: two games on this PC, one hosting and one joining it (yours on mouse and keyboard, the second on controller 1). Needs a strong PC."),
                _ => r,
            };
            if r.clicked() {
                match label {
                    "Saves" => self.set_page(Page::Saves),
                    "Two games" => self.two_games(),
                    _ => self.story(),
                }
            }
            x = b.right() + 12.0;
        }
        let mut x = lb.right();
        for (ic, label, w) in [(Icon::Settings, "Settings", 130.0), (Icon::Refresh, "Check for updates", 196.0)] {
            let b = Rect::from_min_size(pos2(x - w, by), vec2(w, bottom_btn_h));
            let can = label == "Settings" || (!self.upd.busy() && self.game.is_none() && self.demo.is_none());
            let r = theme::flat_button(ui, b, ("bottom", label), Some(ic), label, None, 15.0, can || self.demo.is_some());
            if r.clicked() {
                if label == "Settings" {
                    self.set_page(Page::Settings);
                } else if self.demo.is_some() {
                    self.message = Some(("Demo mode: no update check.".into(), CYAN));
                } else {
                    self.check_updates(false);
                }
            }
            x = b.left() - 12.0;
        }
        self.news_feed(ui, feed);
        self.act(act);
    }

    /// The big card of a top server.
    fn hero_card(&mut self, ui: &mut egui::Ui, hero: Rect, r: &Row) -> Option<Act> {
        let p = ui.painter().clone();
        let s = r.shown(self.settings.streamer);
        let resp = ui.interact(hero, ui.scope_id().with("hero"), Sense::click());
        p.rect_filled(hero, CornerRadius::same(3), glass(215));
        // The server's colour on the right, as its banner would be.
        let hue = theme::hue_of(&s.title);
        theme::gradient(&p, Rect::from_min_max(pos2(hero.center().x - hero.width() * 0.1, hero.top()), hero.max), [Color32::TRANSPARENT, hue.gamma_multiply(0.10), hue.gamma_multiply(0.04), Color32::TRANSPARENT]);
        let ic = Rect::from_min_size(hero.min + vec2(48.0, 36.0), Vec2::splat(125.0));
        server_icon(&p, ic, &s.title, true);
        let tx = ic.right() + 35.0;
        let g = p.layout_job(name_job(&s.name, 30.0, false, hero.right() - tx - 40.0, false, TEXT));
        p.galley(pos2(tx, ic.top() + 2.0), g, TEXT);
        let g = p.layout_job(wrapped(s.description.clone(), 15.5, theme::mix(DIM, TEXT, 0.6), (hero.width() * 0.32).max(300.0), 3));
        p.galley(pos2(tx, ic.top() + 50.0), g, TEXT);
        let py = ic.bottom() + 28.0;
        theme::icon(&p, Rect::from_center_size(pos2(ic.left() + 30.0, py), Vec2::splat(15.0)), Icon::Users, DIM);
        p.text(pos2(ic.left() + 46.0, py), Align2::LEFT_CENTER, players_text(r), font(15.5), TEXT);
        if r.password == Some(true) {
            theme::icon(&p, Rect::from_center_size(pos2(ic.left() + 8.0, py), Vec2::splat(13.0)), Icon::Lock, AMBER);
        }
        let cb = Rect::from_min_size(pos2(ic.left(), (hero.bottom() - 36.0 - 41.0).max(py + 22.0)), vec2(115.0, 41.0));
        let blocked = self.blocked();
        let c = theme::flat_button(ui, cb, "hero-connect", None, "Connect", Some(ACCENT), 15.5, blocked.is_none());
        let c = match &blocked {
            Some(b) => c.on_hover_text(b.clone()),
            None => c,
        };
        let hr = Rect::from_center_size(pos2(cb.right() + 34.0, cb.center().y), Vec2::splat(28.0));
        let h = ui.interact(hr, ui.scope_id().with("hero-fav"), Sense::click()).on_hover_text(if r.favourite { "Remove from favourites" } else { "Favourite" });
        theme::heart(&p, hr.center(), 9.0, r.favourite, if r.favourite { ACCENT_TEXT } else if h.hovered() { TEXT } else { DIM }, 1.6);
        // Tags at the bottom right: the game type first.
        let mut chips: Vec<String> = Vec::new();
        let on = self.settings.streamer;
        if !r.gametype.is_empty() {
            chips.push(hid(&r.gametype, on));
        }
        for t in &r.tags {
            if !chips.iter().any(|c| c.eq_ignore_ascii_case(t)) {
                chips.push(hid(t, on));
            }
        }
        let mut x = hero.right() - 44.0;
        let cy = cb.center().y + 8.0;
        for c in chips.iter().take(5) {
            let w = theme::chip_width(&p, c, 13.5);
            if x - w < tx {
                break;
            }
            x -= w;
            theme::chip_box(&p, pos2(x, cy), c, 13.5, TEXT);
            x -= 8.0;
        }
        if c.clicked() {
            Some(Act::Join(r.key.clone()))
        } else if h.clicked() {
            Some(Act::Fav(r.key.clone()))
        } else if resp.clicked() {
            Some(Act::Open(r.key.clone()))
        } else {
            None
        }
    }

    /// The news column: the newest release's notes when the update check read them, else ours.
    fn news_feed(&mut self, ui: &mut egui::Ui, r: Rect) {
        let p = ui.painter().clone();
        p.rect_filled(r, CornerRadius::same(3), glass(200));
        theme::icon(&p, Rect::from_center_size(pos2(r.left() + 22.0, r.top() + 22.0), Vec2::splat(17.0)), Icon::News, DIM);
        p.text(pos2(r.left() + 42.0, r.top() + 22.0), Align2::LEFT_CENTER, "vimp news", font(18.0), TEXT);
        let mut items: Vec<(String, String, String)> = Vec::new();
        if let Some(n) = &self.news {
            let notes: String = n.notes.lines().map(|l| l.trim_start_matches(['#', '*', '-', ' '])).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n");
            items.push((n.title.clone(), n.date.clone(), notes));
        }
        let ver = format!("vimp {}", env!("CARGO_PKG_VERSION"));
        items.push((
            "Server browser".into(),
            ver.clone(),
            "Find servers, see who is playing and what they run, and join in one click. Type > and an address in the search box to connect straight away.".into(),
        ));
        items.push(("Host your own".into(), ver.clone(), "Name, description, tags and icon for your server: Settings > Your server, or server.cfg (sv_projectDesc, sets tags).".into()));
        items.push(("Streamer mode".into(), ver.clone(), "Settings > Streamer mode hides every address and room code here; the game's online menu shows none.".into()));
        let inner = Rect::from_min_max(pos2(r.left() + 12.0, r.top() + 46.0), pos2(r.right() - 12.0, r.bottom() - 10.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
        let img = self.news_img.clone();
        egui::ScrollArea::vertical().id_salt("news").auto_shrink([false, false]).max_height(inner.height()).show(&mut child, |ui| {
            for (k, (title, date, body)) in items.iter().enumerate() {
                let w = ui.available_width();
                let g_body = ui.painter().layout(body.clone(), font(15.0), TEXT, w - 30.0);
                let img_h = if k == 0 && img.is_some() { (w - 30.0) / 2.0 + 14.0 } else { 0.0 };
                let h = 44.0 + g_body.size().y + img_h + 22.0;
                let (b, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
                let p = ui.painter();
                theme::logo(p, Rect::from_min_size(b.min + vec2(0.0, 2.0), Vec2::splat(22.0)));
                p.text(b.min + vec2(30.0, 0.0), Align2::LEFT_TOP, title, font(15.0), ACCENT_TEXT);
                p.text(b.min + vec2(30.0, 20.0), Align2::LEFT_TOP, date, font(14.0), DIM);
                p.galley(b.min + vec2(30.0, 44.0), g_body, TEXT);
                if let (0, Some(t)) = (k, &img) {
                    let ir = Rect::from_min_size(pos2(b.left() + 30.0, b.top() + h - 22.0 - img_h + 10.0), vec2(w - 30.0, img_h - 14.0));
                    theme::cover(p, ir, t, Color32::WHITE);
                }
            }
        });
    }

    /// Two games on this PC (the pack's tools\\two-games.ps1).
    fn two_games(&mut self) {
        if self.demo.is_some() {
            self.message = Some(("Demo mode: no games are started.".into(), CYAN));
            return;
        }
        self.recheck_pack();
        if let Some(why) = self.blocked() {
            self.message = Some((why, RED));
            return;
        }
        let spec = self.spec(Mode::Story);
        self.message = Some(match vimp_launcher::launch::start_two_games(&spec.pack_dir, &spec.game_dir, &spec.name) {
            Ok(()) => ("starting two games: the second starts once the first hosts".into(), GREEN),
            Err(e) => (e, RED),
        });
    }

    fn story(&mut self) {
        if self.demo.is_some() {
            self.message = Some(("Demo mode: story mode is not started.".into(), CYAN));
            return;
        }
        if self.start(Mode::Story) {
            self.message = Some(("starting the game in story mode (F7 joins or hosts)".into(), GREEN));
        }
    }
}

/// 14000 as "14,000".
fn fmt_count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Saves and Settings: the pack, updates and the game.
impl App {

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
                ui.label(RichText::new(self.scrub(l)).color(DIM).size(12.0));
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
                    ui.small(RichText::new(self.scrub(&l)).monospace());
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

    /// A page of cards (Saves, Settings) in a column under the top bar.
    fn column_page(&mut self, ui: &mut egui::Ui, full: Rect, title: &str, add: impl FnOnce(&mut Self, &mut egui::Ui)) {
        let w = full.width().min(980.0);
        let col = Rect::from_min_max(pos2(full.center().x - w / 2.0, full.top() + TOP_H + 4.0), pos2(full.center().x + w / 2.0, full.bottom() - 30.0));
        ui.painter().text(col.min, Align2::LEFT_TOP, title, font(28.0), TEXT);
        let body = Rect::from_min_max(col.min + vec2(0.0, 52.0), col.max);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body));
        egui::ScrollArea::vertical().id_salt(title).auto_shrink([false, false]).max_height(body.height()).show(&mut child, |ui| {
            ui.set_width(body.width() - 14.0);
            add(self, ui);
            ui.add_space(20.0);
        });
    }

    fn saves_page(&mut self, ui: &mut egui::Ui, full: Rect) {
        self.column_page(ui, full, "Saves", |app, ui| {
            theme::card(ui, |ui| {
                ui.set_width(ui.available_width());
                app.saves_ui(ui);
            });
        });
    }

    /// Legal notices (`vimp_launcher::legal`).
    fn legal_page(&mut self, ui: &mut egui::Ui, full: Rect) {
        self.column_page(ui, full, "Legal", |_app, ui| {
            theme::card(ui, |ui| {
                ui.set_width(ui.available_width());
                for (head, text) in vimp_launcher::legal::NOTICES {
                    theme::section(ui, head);
                    ui.add_space(4.0);
                    ui.label(RichText::new(*text).color(DIM).size(14.0));
                    ui.add_space(12.0);
                }
            });
        });
    }

    fn settings_page(&mut self, ui: &mut egui::Ui, full: Rect) {
        let mut changed = false;
        self.load_game_settings();
        self.column_page(ui, full, "Settings", |app, ui| {
            let field_w = 420.0;
            if ui.button(RichText::new("Legal notices").size(14.0)).clicked() {
                app.set_page(Page::Legal);
            }
            ui.add_space(8.0);
            theme::card(ui, |ui| {
                ui.set_width(ui.available_width());
                let (label, help) = game_settings::launcher("streamer_mode");
                theme::section(ui, label);
                ui.add_space(6.0);
                changed |= ui.checkbox(&mut app.settings.streamer, RichText::new("Streamer mode: hide every IP address, address code and room code").size(15.0)).on_hover_text(help).changed();
                ui.label(RichText::new(help).color(DIM).size(12.5));
            });
            ui.add_space(12.0);
            ui.horizontal_top(|ui| {
                let w = (ui.available_width() - 12.0) / 2.0;
                ui.allocate_ui_with_layout(vec2(w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                    theme::card(ui, |ui| {
                        ui.set_width(w - 32.0);
                        app.pack_card(ui);
                    });
                });
                ui.allocate_ui_with_layout(vec2(w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                    theme::card(ui, |ui| {
                        ui.set_width(w - 32.0);
                        app.game_card(ui);
                    });
                });
            });
            ui.add_space(12.0);
            theme::card(ui, |ui| {
                ui.set_width(ui.available_width());
                theme::section(ui, "Player");
                ui.add_space(6.0);
                egui::Grid::new("s-player").num_columns(2).spacing([24.0, 10.0]).min_col_width(150.0).show(ui, |ui| {
                    changed |= launcher_row(ui, "name", |ui| ui.add(egui::TextEdit::singleline(&mut app.settings.name).desired_width(240.0)).changed());
                });
            });
            ui.add_space(12.0);
            theme::card(ui, |ui| {
                ui.set_width(ui.available_width());
                theme::section(ui, "Game and pack");
                ui.add_space(6.0);
                egui::Grid::new("s-game").num_columns(2).spacing([24.0, 10.0]).min_col_width(150.0).show(ui, |ui| {
                    let hint = app.exe_dir.display().to_string();
                    changed |= launcher_row(ui, "pack_dir", |ui| ui.add(egui::TextEdit::singleline(&mut app.settings.pack_dir).hint_text(hint).desired_width(field_w)).changed());
                    let hint = if app.pack.game_dir.as_os_str().is_empty() { "the folder with game_scarlett_master.exe".to_string() } else { app.pack.game_dir.display().to_string() };
                    changed |= launcher_row(ui, "game_dir", |ui| ui.add(egui::TextEdit::singleline(&mut app.settings.game_dir).hint_text(hint).desired_width(field_w)).changed());
                    changed |= launcher_row(ui, "console", |ui| {
                        let before = app.settings.console;
                        egui::ComboBox::from_id_salt("console").selected_text(app.settings.console.arg()).show_ui(ui, |ui| {
                            ui.selectable_value(&mut app.settings.console, Console::SeriesX, "series-x (default)");
                            ui.selectable_value(&mut app.settings.console, Console::SeriesS, "series-s (1080p, lighter)");
                        });
                        before != app.settings.console
                    });
                    changed |= launcher_row(ui, "keep_ram_gb", |ui| ui.add(egui::DragValue::new(&mut app.settings.keep_ram_gb).range(0..=KEEP_RAM_MAX)).changed());
                    changed |= launcher_row(ui, "run_world", |ui| ui.checkbox(&mut app.settings.run_world, "this PC runs the shared peds and traffic (-RunWorld)").changed());
                });
            });
            ui.add_space(12.0);
            app.game_settings_cards(ui);
            ui.add_space(12.0);
            theme::card(ui, |ui| {
                ui.set_width(ui.available_width());
                theme::section(ui, "Network");
                ui.add_space(6.0);
                let streamer = app.settings.streamer;
                egui::Grid::new("s-net").num_columns(2).spacing([24.0, 10.0]).min_col_width(150.0).show(ui, |ui| {
                    changed |= launcher_row(ui, "port", |ui| ui.add(egui::DragValue::new(&mut app.settings.port).range(1024..=65535)).changed());
                    let hint = if streamer && !app.pack.ini_rendezvous.is_empty() {
                        "hidden (streamer mode)".to_string()
                    } else if app.pack.ini_rendezvous.is_empty() {
                        "host:port, for room codes and the internet list".to_string()
                    } else {
                        app.pack.ini_rendezvous.clone()
                    };
                    changed |= launcher_row(ui, "rendezvous", |ui| ui.add(egui::TextEdit::singleline(&mut app.settings.rendezvous).hint_text(hint).password(streamer).desired_width(300.0)).changed());
                    changed |= launcher_row(ui, "master_url", |ui| ui.add(egui::TextEdit::singleline(&mut app.settings.master_url).hint_text(vimp_proto::master::DEFAULT_MASTER).desired_width(300.0)).changed());
                    changed |= launcher_row(ui, "show_public", |ui| ui.checkbox(&mut app.settings.show_public, "also show the rendezvous service's public list").changed());
                });
            });
            ui.add_space(12.0);
            changed |= app.host_settings(ui);
            ui.add_space(10.0);
            ui.label(RichText::new(if app.demo.is_some() { "Demo mode: settings are not saved.".to_string() } else { format!("Saved in {}", app.ini_path.display()) }).color(FAINT).size(12.0));
        });
        if changed {
            self.changed();
            self.recheck_pack();
        }
    }

    /// larp's settings files of the pack, read again when Settings opens or the pack moves.
    fn load_game_settings(&mut self) {
        let path = game_settings::settings_path(&self.pack.dir);
        if self.game_ini.as_ref().is_none_or(|g| g.path != path) {
            self.game_ini = Some(GameSettings::load(&self.pack.dir));
            self.game_note = None;
        }
    }

    /// Why larp's settings cannot be changed now.
    fn game_settings_locked(&self) -> Option<&'static str> {
        if self.demo.is_some() {
            Some("Demo mode: the game's settings are shown, not saved.")
        } else if self.game.is_some() {
            Some("Close the game to change these here (larp's F10 menu changes them while it runs).")
        } else {
            None
        }
    }

    /// The outcome of a write to larp's files, shown under the cards.
    fn game_written(&mut self, r: std::io::Result<()>, what: &str) {
        self.game_note = Some(match r {
            Ok(()) => (format!("{what}: saved for the next start"), GREEN),
            Err(e) => (format!("{what}: not saved ({e})"), RED),
        });
    }

    /// Settings > Game start and Graphics: larp's own files (`game_settings`).
    fn game_settings_cards(&mut self, ui: &mut egui::Ui) {
        let Some(mut g) = self.game_ini.take() else { return };
        let locked = self.game_settings_locked();
        let mut set: Option<(&'static game_settings::Opt, Option<&'static str>)> = None;
        let mut set_start: Option<(&'static game_settings::StartOpt, &'static str)> = None;
        let mut reset: Option<Section> = None;
        theme::card(ui, |ui| {
            ui.set_width(ui.available_width());
            theme::section(ui, "Game start");
            ui.label(RichText::new("larp reads these when the game starts (menu_style.ini beside the saves).").color(FAINT).size(12.0));
            if let Some(why) = locked {
                ui.label(RichText::new(why).color(AMBER).size(12.5));
            }
            ui.add_space(6.0);
            ui.add_enabled_ui(locked.is_none(), |ui| {
                egui::Grid::new("s-start").num_columns(2).spacing([24.0, 10.0]).min_col_width(150.0).show(ui, |ui| {
                    for o in game_settings::START_OPTIONS {
                        let now = g.start_value(o);
                        help_row(ui, o.label, o.help, |ui| {
                            let shown = o.values.iter().find(|(v, _)| *v == now).map_or(now, |(_, s)| s);
                            egui::ComboBox::from_id_salt(("start", o.key)).width(220.0).selected_text(shown).show_ui(ui, |ui| {
                                for (v, s) in o.values {
                                    if ui.selectable_label(*v == now, *s).clicked() && *v != now {
                                        set_start = Some((o, v));
                                    }
                                }
                            });
                            false
                        });
                    }
                });
            });
        });
        ui.add_space(12.0);
        theme::card(ui, |ui| {
            ui.set_width(ui.available_width());
            theme::section(ui, "Graphics");
            ui.label(
                RichText::new("larp's picture settings (settings.ini beside the saves), the same as its F10 menu in game. Default leaves larp's or the game's own value.")
                    .color(FAINT)
                    .size(12.0),
            );
            if let Some(why) = locked {
                ui.label(RichText::new(why).color(AMBER).size(12.5));
            }
            ui.add_space(6.0);
            ui.add_enabled_ui(locked.is_none(), |ui| {
                egui::Grid::new("s-picture").num_columns(2).spacing([24.0, 10.0]).min_col_width(150.0).show(ui, |ui| {
                    for o in game_settings::OPTIONS.iter().filter(|o| o.section == Section::Picture) {
                        if let Some(v) = option_row(ui, o, g.value(o)) {
                            set = Some((o, v));
                        }
                    }
                });
                ui.add_space(6.0);
                if ui.button("Reset graphics to default").on_hover_text("Every option above back to Default").clicked() {
                    reset = Some(Section::Picture);
                }
                ui.add_space(8.0);
                egui::CollapsingHeader::new(RichText::new("More graphics options (untested)").size(14.0)).id_salt("s-untested").show(ui, |ui| {
                    ui.label(
                        RichText::new("The game's own options. It reads them, but their effect under larp has not been checked: change one at a time, and reset them if the game looks wrong or crashes.")
                            .color(AMBER)
                            .size(12.0),
                    );
                    ui.add_space(6.0);
                    egui::Grid::new("s-untested-grid").num_columns(2).spacing([24.0, 10.0]).min_col_width(150.0).show(ui, |ui| {
                        for o in game_settings::OPTIONS.iter().filter(|o| o.section == Section::Untested) {
                            if let Some(v) = option_row(ui, o, g.value(o)) {
                                set = Some((o, v));
                            }
                        }
                    });
                    ui.add_space(6.0);
                    if ui.button("Reset untested options to default").clicked() {
                        reset = Some(Section::Untested);
                    }
                });
            });
            if let Some((text, color)) = &self.game_note {
                ui.add_space(6.0);
                ui.label(RichText::new(text.as_str()).color(*color).size(12.5));
            }
            ui.label(RichText::new(format!("Kept in {}", g.path.display())).color(FAINT).size(12.0));
        });
        if locked.is_none() && (set.is_some() || set_start.is_some() || reset.is_some()) {
            self.write_game_settings(&mut g, set, set_start, reset);
        }
        self.game_ini = Some(g);
    }

    /// Writes what was changed on the page, unless a larp runs (its F10 menu writes the same files).
    fn write_game_settings(
        &mut self,
        g: &mut GameSettings,
        set: Option<(&'static game_settings::Opt, Option<&'static str>)>,
        set_start: Option<(&'static game_settings::StartOpt, &'static str)>,
        reset: Option<Section>,
    ) {
        if let Some(why) = saves::game_running(&self.pack.dir) {
            self.game_note = Some((format!("Not saved: {why}"), RED));
            return;
        }
        if let Some((o, v)) = set {
            let r = g.set(o, v);
            self.game_written(r, o.label);
        }
        if let Some((o, v)) = set_start {
            let r = g.set_start(o, v);
            self.game_written(r, o.label);
        }
        if let Some(section) = reset {
            let r = g.reset(section);
            self.game_written(r, if section == Section::Picture { "Graphics" } else { "Untested options" });
        }
    }
}

/// A settings row: the label (its help as a tooltip), the widget, and the help under it.
fn help_row(ui: &mut egui::Ui, label: &str, help: &str, add: impl FnOnce(&mut egui::Ui) -> bool) -> bool {
    ui.label(label).on_hover_text(help);
    let changed = ui
        .vertical(|ui| {
            ui.set_max_width(560.0);
            let c = add(ui);
            ui.label(RichText::new(help).color(FAINT).size(12.0));
            c
        })
        .inner;
    ui.end_row();
    changed
}

/// A row of one of the launcher's own settings, with its help (`game_settings::LAUNCHER`).
fn launcher_row(ui: &mut egui::Ui, key: &str, add: impl FnOnce(&mut egui::Ui) -> bool) -> bool {
    let (label, help) = game_settings::launcher(key);
    help_row(ui, label, help, add)
}

/// A row of larp's settings.ini: Default and the option's values. The new value when one is
/// picked (`Some(None)`: back to Default).
fn option_row(ui: &mut egui::Ui, o: &'static game_settings::Opt, now: Option<&str>) -> Option<Option<&'static str>> {
    let mut out = None;
    let default = format!("Default ({})", game_settings::default_text(o.key));
    help_row(ui, o.label, o.help, |ui| {
        let shown = now.map_or_else(|| default.clone(), game_settings::show);
        egui::ComboBox::from_id_salt(("opt", o.key)).width(260.0).selected_text(shown).show_ui(ui, |ui| {
            if ui.selectable_label(now.is_none(), default.as_str()).clicked() && now.is_some() {
                out = Some(None);
            }
            for v in o.values {
                if ui.selectable_label(now == Some(*v), game_settings::show(v)).clicked() && now != Some(*v) {
                    out = Some(Some(*v));
                }
            }
        });
        false
    });
    out
}

/// Settings > Your server: what the browser shows when this PC hosts, with a preview.
impl App {
    fn host_settings(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        theme::card(ui, |ui| {
            ui.set_width(ui.available_width());
            theme::section(ui, "Your server");
            ui.label(RichText::new("What you host with Host a server, and what the server browser shows. Empty: the pack's vimp.ini (server_name, server_tags...), else the listen server's server.cfg.").color(FAINT).size(12.0));
            ui.add_space(8.0);
            let h = &mut self.settings.host;
            egui::Grid::new("s-host").num_columns(2).spacing([24.0, 10.0]).min_col_width(150.0).show(ui, |ui| {
                changed |= launcher_row(ui, "host_name", |ui| ui.add(egui::TextEdit::singleline(&mut h.name).hint_text("e.g. ^5Vice ^7Nights").desired_width(420.0)).changed());
                changed |= launcher_row(ui, "host_description", |ui| ui.add(egui::TextEdit::multiline(&mut h.description).hint_text("What players find there").desired_rows(2).desired_width(420.0)).changed());
                changed |= launcher_row(ui, "host_tags", |ui| ui.add(egui::TextEdit::singleline(&mut h.tags).hint_text("racing, freeroam, eu").desired_width(420.0)).changed());
                changed |= launcher_row(ui, "host_gametype", |ui| ui.add(egui::TextEdit::singleline(&mut h.gametype).hint_text("Freeroam").desired_width(200.0)).changed());
                changed |= launcher_row(ui, "host_icon", |ui| ui.add(egui::TextEdit::singleline(&mut h.icon).hint_text("https://.../icon.png").desired_width(420.0)).changed());
                changed |= launcher_row(ui, "host_banner", |ui| ui.add(egui::TextEdit::singleline(&mut h.banner).hint_text("https://.../banner.png").desired_width(420.0)).changed());
                changed |= launcher_row(ui, "host_max_players", |ui| ui.add(egui::DragValue::new(&mut h.max_players).range(0..=1024)).changed());
            });
            // The descriptions are one line in the ini.
            if h.description.contains(['\r', '\n']) {
                h.description = h.description.replace(['\r', '\n'], " ");
            }
            egui::Grid::new("s-host-list").num_columns(2).spacing([24.0, 10.0]).min_col_width(150.0).show(ui, |ui| {
                let s = &mut self.settings;
                changed |= launcher_row(ui, "host_password", |ui| {
                    let mut pw = s.host_password.expose().to_string();
                    let c = ui.add(egui::TextEdit::singleline(&mut pw).hint_text("none").password(true).desired_width(240.0)).changed();
                    if c {
                        s.host_password = Token::new(&pw);
                    }
                    c
                });
                changed |= launcher_row(ui, "list_my_server", |ui| ui.checkbox(&mut s.list_my_server, "listed: on the Internet tab (anyone can see its name and address)").changed());
                changed |= launcher_row(ui, "host_license_key", |ui| {
                    let mut k = s.license_key.expose().to_string();
                    let c = ui.add(egui::TextEdit::singleline(&mut k).hint_text("vimp_... (from the master list's page)").password(true).desired_width(300.0)).changed();
                    if c {
                        s.license_key = Token::new(&k);
                    }
                    c
                });
            });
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
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_PITCH), Sense::hover());
            paint_row(ui, r.shrink2(vec2(0.0, 1.0)), &preview, false, self.settings.streamer, self.ours());
            if !self.settings.list_my_server {
                ui.label(RichText::new("Not on the internet list: turn on \"List my server\" above. LAN players see it anyway.").color(FAINT).size(12.0));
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

/// `--shot`: once the window has settled (the background is in), save a frame as PNG and close.
impl App {
    fn take_shot(&mut self, ctx: &egui::Context) {
        let Some(s) = &mut self.shot else { return };
        if s.done.load(std::sync::atomic::Ordering::Acquire) || self.started.elapsed() > Duration::from_secs(20) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(50));
        s.frames += 1;
        if s.asked || self.bg.is_none() || s.frames < 6 || self.started.elapsed() < Duration::from_millis(900) {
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
            self.bg = theme::texture(&ctx, "vi-bg", BG_PNG);
            self.news_img = theme::texture(&ctx, "vi-news", NEWS_PNG);
            self.styled = true;
        }
        self.fit_zoom(&ctx);
        self.tick();
        self.track_connect();
        let full = ctx.content_rect();
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            self.paint_background(ui.painter(), full);
            self.top_bar(ui, full);
            match self.page {
                Page::Home => self.home(ui, full),
                Page::Saves => self.saves_page(ui, full),
                Page::Settings => self.settings_page(ui, full),
                Page::Legal => self.legal_page(ui, full),
                Page::Detail => self.detail_page(ui, full),
                _ => self.list_page(ui, full),
            }
            let ver = format!("vimp {}{}", env!("CARGO_PKG_VERSION"), self.installed.as_ref().map(|v| format!(" \u{00b7} pack {v}")).unwrap_or_default());
            ui.painter().text(full.right_bottom() - vec2(10.0, 8.0), Align2::RIGHT_BOTTOM, ver, font(14.0), ACCENT_TEXT.gamma_multiply(0.85));
            if self.game.is_some() {
                ui.painter().text(full.left_bottom() + vec2(18.0, -8.0), Align2::LEFT_BOTTOM, "\u{25cf} Game running", font(14.0), GREEN);
            }
            self.toast(ui, full);
        });
        self.filter_menu(&ctx, full);
        self.sort_menu(&ctx, full);
        self.direct_modal(&ctx);
        self.connect_overlay(&ctx);
        if ui.input(|i| i.viewport().close_requested()) {
            self.prefetch = None;
        } else {
            self.poll_prefetch();
        }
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
        let busy = self.game.is_some() || self.browser.waiting() || self.pending.is_some() || self.upd.busy() || self.saves.rx.is_some() || self.connect.is_some() || self.toast.as_ref().is_some_and(|(_, t)| t.elapsed() < Duration::from_secs(10));
        ctx.request_repaint_after(if busy { Duration::from_millis(50) } else { Duration::from_millis(500) });
        if ui.input(|i| i.viewport().close_requested()) && self.dirty.is_some() {
            self.save_now();
        }
    }
}

fn main() -> eframe::Result {
    let a = args();
    let shot = a.shot.is_some();
    let size = a.size.unwrap_or(if shot { [1920.0, 1080.0] } else { [1600.0, 900.0] });
    let mut viewport = egui::ViewportBuilder::default().with_title("vimp").with_inner_size(size).with_min_inner_size([1100.0, 720.0]);
    if shot {
        // A screenshot run is drawn off every screen, takes no focus and has no taskbar button.
        viewport = viewport.with_active(false).with_taskbar(false).with_position(a.pos.unwrap_or([-5000.0, -5000.0]));
    } else if let Some(p) = a.pos {
        viewport = viewport.with_position(p);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("vimp launcher", options, Box::new(move |_cc| Ok(Box::new(App::new(&a)))))
}
