//! vimp launcher: the window. Server list (LAN, favourites, recent), direct connect, Host, the
//! pack check, pack updates, saves (import, back up) and settings; the game is started through the
//! pack's play.ps1 (see launch.rs), the pack is kept up to date from GitHub Releases (see
//! update.rs), saves are found, imported and backed up by saves.rs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText};
use vimp_launcher::browser::{Browser, JoinDecision, Status, Verdict, join_decision, key_of, resolve, verdict};
use vimp_launcher::query::TIMEOUT;
use vimp_launcher::launch::{Console, KEEP_RAM_MAX, LaunchSpec, Mode, Outcome, Running, newest_log};
use vimp_launcher::pack::{self, PackReport};
use vimp_launcher::saves::{self, Found, Imported, Layout, When};
use vimp_launcher::settings::{self, Settings};
use vimp_launcher::update::{self, Applied, Feed, Token};

const REFRESH_EVERY: Duration = Duration::from_secs(20);
const RED: Color32 = Color32::from_rgb(235, 90, 80);
const GREEN: Color32 = Color32::from_rgb(110, 200, 120);
const AMBER: Color32 = Color32::from_rgb(230, 180, 70);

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
        if token.is_none() {
            return send(UpdMsg::Off("updates off (no update token in this launcher build)".into()));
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Public,
    Lan,
    Favourites,
    Recent,
    Settings,
}

struct App {
    exe_dir: PathBuf,
    ini_path: PathBuf,
    settings: Settings,
    dirty: Option<Instant>,
    browser: Browser,
    tab: Tab,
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
}

fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_else(|| PathBuf::from("."))
}

impl App {
    fn new() -> Self {
        let exe_dir = exe_dir();
        let ini_path = exe_dir.join(settings::FILE);
        let settings = Settings::load(&ini_path);
        let settings_tab = settings.tab.clone();
        let mut browser = Browser::new(settings.port);
        for s in settings.favourites.iter().chain(settings.recent.iter()) {
            browser.ensure(&s.target);
        }
        let mut app = Self {
            exe_dir,
            ini_path,
            settings,
            dirty: None,
            browser,
            tab: match settings_tab.as_str() {
                "favourites" => Tab::Favourites,
                "recent" => Tab::Recent,
                "public" => Tab::Public,
                _ => Tab::Lan,
            },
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
            upd: Upd::Checking("starting".into(), 0.0),
            upd_rx: None,
            latest: None,
            upd_changes: Vec::new(),
            self_exe: std::env::current_exe().ok(),
            restart_from: None,
            installed: None,
            saves: SavesUi { public_larp: saves::public_larp_dir(), ..Default::default() },
        };
        app.recheck_pack();
        app.message = app.browser.error.clone().map(|e| (e, RED));
        let mut args = std::env::args().skip(1);
        let after = args.next().filter(|a| a == update::AFTER_UPDATE).map(|_| args.next().unwrap_or_default());
        if let Some(from) = &after {
            app.message = Some((format!("the launcher was updated (from {})", if from.is_empty() { "an older one" } else { from }), GREEN));
        }
        app.check_updates(after.is_some());
        app
    }

    fn check_updates(&mut self, after_update: bool) {
        if self.upd_rx.is_some() || self.game.is_some() {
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
        self.pack = pack::check(&self.pack_dir(), &self.settings.game_dir);
        self.installed = vimp_launcher::manifest::Manifest::read_stamp(&self.pack.dir).and_then(Result::ok).map(|m| m.version);
        self.pack_at = Instant::now();
    }

    fn changed(&mut self) {
        self.dirty = Some(Instant::now());
    }

    fn save_now(&mut self) {
        if let Err(e) = self.settings.save(&self.ini_path) {
            self.message = Some((format!("cannot save {}: {e}", self.ini_path.display()), RED));
        }
        self.dirty = None;
    }

    fn refresh(&mut self) {
        let rv = resolve(&self.settings.rendezvous);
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
            rendezvous: self.settings.rendezvous.clone(),
            port: self.settings.port,
            public: self.settings.list_my_server,
            mode,
        }
    }

    /// Why the game cannot start now, if it cannot.
    fn blocked(&self) -> Option<String> {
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
            self.browser.ask(&key, resolve(&self.settings.rendezvous), Instant::now());
        }
        self.pending = Some((key, Instant::now()));
        self.try_pending();
    }

    fn try_pending(&mut self) {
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
        if self.start(Mode::Host) {
            self.message = Some((format!("starting the game as host on UDP {}", self.settings.port), GREEN));
        }
    }

    fn latest_protocol(&self) -> Option<u16> {
        self.latest.as_ref().and_then(|(_, p)| *p)
    }

    fn tick(&mut self) {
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
        if self.pending.is_some() {
            self.try_pending();
        }
        if self.refreshed.is_none_or(|t| now.saturating_duration_since(t) >= REFRESH_EVERY) && self.tab != Tab::Settings {
            self.refresh();
        }
        if now.saturating_duration_since(self.pack_at) >= Duration::from_secs(5) {
            self.recheck_pack();
        }
        if self.dirty.is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_millis(600)) {
            self.save_now();
        }
    }

    fn top(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading(RichText::new("vimp").strong());
            ui.separator();
            let before = self.tab;
            if self.settings.show_public {
                let n = self.browser.entries.iter().filter(|e| e.public).count();
                ui.selectable_value(&mut self.tab, Tab::Public, format!("Public ({n})"));
            } else if self.tab == Tab::Public {
                self.tab = Tab::Lan;
            }
            ui.selectable_value(&mut self.tab, Tab::Lan, "LAN");
            ui.selectable_value(&mut self.tab, Tab::Favourites, format!("Favourites ({})", self.settings.favourites.len()));
            ui.selectable_value(&mut self.tab, Tab::Recent, format!("Recent ({})", self.settings.recent.len()));
            ui.selectable_value(&mut self.tab, Tab::Settings, "Settings");
            if before != self.tab && self.tab != Tab::Settings {
                self.refresh();
                self.settings.tab = match self.tab {
                    Tab::Favourites => "favourites",
                    Tab::Recent => "recent",
                    Tab::Public => "public",
                    _ => "lan",
                }
                .into();
                self.changed();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Refresh").clicked() {
                    self.refresh();
                }
                if self.browser.waiting() {
                    ui.spinner();
                }
            });
        });
    }

    fn rows(&self) -> Vec<vimp_launcher::browser::Entry> {
        let port = self.settings.port;
        let keys = |list: &[settings::Saved]| list.iter().filter_map(|s| key_of(&s.target, port)).collect::<Vec<_>>();
        match self.tab {
            Tab::Lan => self.browser.entries.iter().filter(|e| e.lan).cloned().collect(),
            Tab::Public => self.browser.entries.iter().filter(|e| e.public).cloned().collect(),
            Tab::Favourites => keys(&self.settings.favourites).iter().filter_map(|k| self.browser.get(k).cloned()).collect(),
            Tab::Recent => keys(&self.settings.recent).iter().filter_map(|k| self.browser.get(k).cloned()).collect(),
            Tab::Settings => Vec::new(),
        }
    }

    fn saved_name(&self, target: &str) -> String {
        self.settings.favourites.iter().chain(self.settings.recent.iter()).find(|s| s.target.eq_ignore_ascii_case(target)).map(|s| s.name.clone()).unwrap_or_default()
    }

    fn server_list(&mut self, ui: &mut egui::Ui) {
        let rows = self.rows();
        let ours = self.pack.protocol();
        if rows.is_empty() {
            ui.add_space(20.0);
            ui.weak(match self.tab {
                Tab::Lan => "No servers found on your network yet. A game that hosts (F7 > Host, or Host below) shows up here.",
                Tab::Favourites => "No favourites. Select a server and press Favourite, or type an address below.",
                Tab::Public if self.settings.rendezvous.trim().is_empty() => "The public list comes from the rendezvous service: set one in Settings.",
                Tab::Public => "No public servers listed right now.",
                _ => "Servers you join show up here.",
            });
            return;
        }
        let mut join = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            egui::Grid::new("servers").striped(true).num_columns(7).min_col_width(40.0).spacing([14.0, 6.0]).show(ui, |ui| {
                for h in ["", "Name", "Players", "Ping", "Lock", "Protocol", "Address"] {
                    ui.label(RichText::new(h).strong());
                }
                ui.end_row();
                for e in &rows {
                    let fav = self.settings.is_favourite(&e.target);
                    ui.label(if fav { RichText::new("*").color(AMBER).strong() } else { RichText::new(" ") });
                    let v = verdict(&e.status, ours);
                    let (name, players, ping, lock, proto) = match &e.status {
                        Status::Up { info, ping_ms } => (
                            if info.hostname.is_empty() { "(no name)".to_string() } else { info.hostname.clone() },
                            format!("{}/{}", info.clients, info.max_clients),
                            format!("{ping_ms} ms"),
                            match info.password {
                                Some(true) => "password",
                                Some(false) => "open",
                                None => "?",
                            }
                            .to_string(),
                            info.protocol.map_or("?".into(), |p| p.to_string()),
                        ),
                        Status::Asking => (self.saved_name(&e.target), "...".into(), "...".into(), String::new(), String::new()),
                        Status::NoAnswer(why) => (format!("{} ({why})", self.saved_name(&e.target)).trim().to_string(), "-".into(), "-".into(), String::new(), String::new()),
                        Status::NotAsked => (
                            format!("{} (room code: needs a rendezvous service to be asked)", self.saved_name(&e.target)).trim().to_string(),
                            "-".into(),
                            "-".into(),
                            String::new(),
                            String::new(),
                        ),
                    };
                    let selected = self.selected.as_deref() == Some(e.target.as_str());
                    let name_text = match v {
                        Verdict::Mismatch { .. } => RichText::new(name).color(RED),
                        _ if matches!(e.status, Status::Up { .. }) => RichText::new(name),
                        _ => RichText::new(name).weak(),
                    };
                    let r = ui.selectable_label(selected, name_text);
                    if r.clicked() {
                        self.selected = Some(e.target.clone());
                    }
                    if r.double_clicked() {
                        join = Some(e.target.clone());
                    }
                    ui.label(players);
                    ui.label(ping);
                    ui.label(if lock == "password" { RichText::new(lock).color(AMBER) } else { RichText::new(lock) });
                    match v {
                        Verdict::Mismatch { server, ours } => {
                            ui.label(RichText::new(format!("{server} (yours {ours}): can't join")).color(RED).strong());
                        }
                        _ => {
                            ui.label(proto);
                        }
                    }
                    ui.monospace(match (&e.room, e.addr) {
                        (Some(code), Some(addr)) => format!("{code}  {addr}"),
                        _ => e.target.clone(),
                    });
                    ui.end_row();
                }
            });
        });
        if let Some(t) = join {
            self.join(&t);
        }
    }

    fn side(&mut self, ui: &mut egui::Ui) {
        ui.heading("Server");
        let sel = self.selected.clone().and_then(|t| self.browser.get(&t).cloned());
        match &sel {
            None => {
                ui.weak("Select a server in the list.");
            }
            Some(e) => {
                let info = e.info();
                ui.label(RichText::new(info.map_or_else(|| self.saved_name(&e.target), |i| i.hostname.clone())).strong());
                ui.monospace(&e.target);
                if let Some(i) = info {
                    ui.label(format!("{} of {} players", i.clients, i.max_clients));
                    if !i.version.is_empty() {
                        ui.label(format!("vimp {}", i.version));
                    }
                }
                let v = verdict(&e.status, self.pack.protocol());
                if let Verdict::Mismatch { server, ours } = v {
                    ui.label(RichText::new(update::mismatch_advice(server, ours, self.latest_protocol())).color(RED));
                }
                ui.horizontal(|ui| {
                    let blocked = self.blocked();
                    let can = blocked.is_none() && !matches!(v, Verdict::Mismatch { .. });
                    let r = ui.add_enabled(can, egui::Button::new(RichText::new("Connect").strong()));
                    let r = match (&blocked, v) {
                        (Some(b), _) => r.on_disabled_hover_text(b.clone()),
                        (None, Verdict::Mismatch { .. }) => r.on_disabled_hover_text("protocol mismatch"),
                        _ => r,
                    };
                    if r.clicked() {
                        self.join(&e.target.clone());
                    }
                    let fav = self.settings.is_favourite(&e.target);
                    if ui.button(if fav { "Unfavourite" } else { "Favourite" }).clicked() {
                        let name = info.map(|i| i.hostname.clone()).unwrap_or_else(|| self.saved_name(&e.target));
                        self.settings.toggle_favourite(&e.target, &name);
                        self.changed();
                    }
                });
                if info.and_then(|i| i.password) == Some(true) {
                    ui.label(RichText::new("Needs a password (type it below).").color(AMBER));
                }
            }
        }
        ui.separator();
        ui.heading("Pack");
        ui.small(self.pack.dir.display().to_string());
        let problems = self.pack.problems();
        if problems.is_empty() {
            ui.label(RichText::new("Ready").color(GREEN));
            ui.small(format!("protocol {}{}", self.pack.protocol(), if self.pack.protocol.is_none() { " (assumed)" } else { "" }));
        }
        for p in problems {
            ui.label(RichText::new(p).color(RED));
        }
        for n in self.pack.notes() {
            ui.small(RichText::new(n).color(AMBER));
        }
        self.updates_ui(ui);
        ui.separator();
        self.saves_ui(ui);
        ui.separator();
        ui.heading("Game");
        if let Some(g) = &self.game {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("running");
            });
            if let Some(l) = g.output.last() {
                ui.small(l.clone());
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
            ui.weak("not running");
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
            ui.small(format!("pack version {v}"));
        }
        match self.upd.clone() {
            Upd::Off(why) => {
                ui.small(RichText::new(why).weak());
            }
            Upd::Checking(line, f) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.small(line);
                });
                if f > 0.0 {
                    ui.add(egui::ProgressBar::new(f).desired_width(220.0).show_percentage());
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
                ui.small(RichText::new("up to date").color(GREEN));
            }
            Upd::Updated(a) => {
                ui.label(RichText::new(format!("updated {} -> {}", a.from.as_deref().unwrap_or("?"), a.to)).color(GREEN));
                for l in &a.lines {
                    ui.small(format!("  {l}"));
                }
                ui.small(format!("downloaded {}{}", vimp_launcher::manifest::size_text(a.downloaded), a.protocol.map_or(String::new(), |p| format!(", protocol {p}"))));
            }
            Upd::Failed(e) => {
                ui.small(RichText::new(format!("update failed: {e}")).color(RED));
                ui.small("The pack was left as it was.");
            }
        }
        if let Some((v, Some(p))) = &self.latest
            && *p != self.pack.protocol()
            && !self.upd.busy()
        {
            ui.small(RichText::new(format!("the newest pack ({v}) speaks protocol {p}; this one speaks {}", self.pack.protocol())).color(AMBER));
        }
        let can = !self.upd.busy() && self.game.is_none() && self.restart_from.is_none();
        let r = ui.add_enabled(can, egui::Button::new("Check for updates"));
        let r = if self.game.is_some() { r.on_disabled_hover_text("close the game first") } else { r };
        if r.clicked() {
            self.check_updates(false);
        }
    }

    fn bottom(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("Direct connect");
            let r = ui.add(egui::TextEdit::singleline(&mut self.direct).hint_text("ip:port, address code XXXXX-XXXXX or room code").desired_width(300.0));
            ui.label("Password");
            ui.add(egui::TextEdit::singleline(&mut self.password).password(true).desired_width(120.0));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let blocked = self.blocked();
            let go = ui.add_enabled(blocked.is_none(), egui::Button::new(RichText::new("Connect").strong()));
            let go = match &blocked {
                Some(b) => go.on_disabled_hover_text(b.clone()),
                None => go,
            };
            let typed = self.direct.trim().to_string();
            if (go.clicked() || (enter && blocked.is_none())) && !typed.is_empty() {
                if let Some(k) = key_of(&typed, self.settings.port) {
                    self.selected = Some(k.clone());
                    self.browser.ensure(&k);
                }
                self.join(&typed);
            } else if go.clicked() && self.selected.is_some() {
                let t = self.selected.clone().unwrap_or_default();
                self.join(&t);
            }
            if r.changed()
                && let Some(k) = key_of(&typed, self.settings.port)
            {
                self.browser.ensure(&k);
                self.browser.ask(&k, resolve(&self.settings.rendezvous), Instant::now());
            }
            ui.separator();
            let host = ui.add_enabled(blocked.is_none(), egui::Button::new(RichText::new("Host").strong()));
            let host = host.on_hover_text(format!("Start the game hosting on UDP {} (F7 shows your code). Others need UDP {} open.", self.settings.port, self.settings.port));
            if host.clicked() {
                self.host();
            }
        });
        if !self.direct.trim().is_empty() && key_of(&self.direct, self.settings.port).is_none() {
            ui.small(RichText::new("not an address or code").color(AMBER));
        }
        if let Some((m, c)) = &self.message {
            ui.label(RichText::new(m).color(*c));
        }
        ui.add_space(4.0);
    }

    fn settings_tab(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        egui::Grid::new("settings").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
            ui.label("Your name");
            changed |= ui.add(egui::TextEdit::singleline(&mut self.settings.name).desired_width(240.0)).changed();
            ui.end_row();
            ui.label("Pack folder");
            changed |= ui.add(egui::TextEdit::singleline(&mut self.settings.pack_dir).hint_text(self.exe_dir.display().to_string()).desired_width(420.0)).changed();
            ui.end_row();
            ui.label("");
            ui.small("The folder with play.bat and play.ps1. Empty: the launcher's own folder.");
            ui.end_row();
            ui.label("Game folder");
            let hint = if self.pack.game_dir.as_os_str().is_empty() { "the folder with game_scarlett_master.exe".to_string() } else { self.pack.game_dir.display().to_string() };
            changed |= ui.add(egui::TextEdit::singleline(&mut self.settings.game_dir).hint_text(hint).desired_width(420.0)).changed();
            ui.end_row();
            ui.label("");
            ui.small("Empty: the folder play.bat remembered (game-dir.txt).");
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
            ui.label("Host port (UDP)");
            changed |= ui.add(egui::DragValue::new(&mut self.settings.port).range(1024..=65535)).changed();
            ui.end_row();
            ui.label("Rendezvous service");
            changed |= ui.add(egui::TextEdit::singleline(&mut self.settings.rendezvous).hint_text("host:port, for room codes (empty: vimp.ini's)").desired_width(300.0)).changed();
            ui.end_row();
            ui.label("Public list");
            changed |= ui.checkbox(&mut self.settings.show_public, "show the rendezvous service's public server list").changed();
            ui.end_row();
            ui.label("");
            changed |= ui
                .checkbox(&mut self.settings.list_my_server, "when I host, put my server on that list (anyone can see its name and address)")
                .changed();
            ui.end_row();
        });
        ui.add_space(8.0);
        ui.small(format!("Saved in {}", self.ini_path.display()));
        if changed {
            self.changed();
            self.recheck_pack();
        }
    }
}

/// Saves: import from another folder or a zip, back up to a zip.
impl App {
    fn saves_job(&mut self, busy: &str, job: impl FnOnce(&mpsc::Sender<SavesMsg>) -> SavesMsg + Send + 'static) {
        if self.saves.rx.is_some() {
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
        ui.heading("Saves");
        let layout = Layout::of(&self.pack.dir);
        let have = layout.containers();
        ui.small(format!("{} save{} in {}", have.len(), if have.len() == 1 { "" } else { "s" }, layout.saves().display()));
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
            ui.add(egui::TextEdit::singleline(&mut self.saves.path).hint_text("or paste a folder or .zip").desired_width(170.0));
            let typed = pack::clean_dir(&self.saves.path);
            if hover(ui.add_enabled(can && !typed.as_os_str().is_empty(), egui::Button::new("Look"))).clicked() {
                self.look_for_saves(None, Some(typed));
            }
        });
        if let Some(pl) = self.saves.public_larp.clone()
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

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.tick();
        egui::Panel::top("top").show(ui, |ui| self.top(ui));
        egui::Panel::bottom("bottom").show(ui, |ui| self.bottom(ui));
        if self.tab != Tab::Settings {
            egui::Panel::right("side").default_size(300.0).min_size(240.0).show(ui, |ui| {
                egui::ScrollArea::vertical().id_salt("side").show(ui, |ui| self.side(ui));
            });
        }
        egui::CentralPanel::default_margins().show(ui, |ui| match self.tab {
            Tab::Settings => self.settings_tab(ui),
            _ => self.server_list(ui),
        });
        if let Some(from) = self.restart_from.take() {
            // The launcher was replaced: start the new one (same path) and close this one.
            if self.dirty.is_some() {
                self.save_now();
            }
            match self.self_exe.as_deref().map(|exe| update::restart(exe, &from)) {
                Some(Ok(_)) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                Some(Err(e)) => self.message = Some((format!("the launcher was updated; start it again ({e})"), AMBER)),
                None => self.message = Some(("the launcher was updated; start it again".into(), AMBER)),
            }
        }
        self.import_window(&ui.ctx().clone());
        let busy = self.game.is_some() || self.browser.waiting() || self.pending.is_some() || self.upd.busy() || self.saves.rx.is_some();
        ui.ctx().request_repaint_after(if busy { Duration::from_millis(100) } else { Duration::from_millis(500) });
        if ui.input(|i| i.viewport().close_requested()) && self.dirty.is_some() {
            self.save_now();
        }
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("vimp launcher").with_inner_size([1120.0, 680.0]).with_min_inner_size([820.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native("vimp launcher", options, Box::new(|_cc| Ok(Box::new(App::new()))))
}
