//! Time and weather sync (FiveM's vSync idea, built in): every game shows one clock and one
//! weather, decided by one authority.
//!
//! - `sv_worldSync host` (the default): one player's game is the source: the listen server's
//!   own player (the first one joined from this machine), else the lowest id. Its game reports
//!   its clock and weather every couple of seconds; the server passes them on and everyone else
//!   applies them. When it leaves, the next is chosen; its game already shows the synced world,
//!   so nothing jumps.
//! - `sv_worldSync server`: the server keeps the clock itself (one game minute every
//!   `sv_clockMsPerMinute` ms, 2000 as GTA V's) and the weather (`sv_weather`, scripts, the
//!   console); every game applies them.
//! - `sv_worldSync off`: each game keeps its own.
//!
//! Scripts and the console (`SetWorldWeather`, `world_weather RAIN`...) override in both modes:
//! the change is sent `forced`, so the source's game applies it too and reports it from then on.

use vimp_proto::{SERVER_ID, ServerMsg, WorldState};

/// Players' reports and the server's own sends this often (ms).
pub const SEND_MS: u64 = 2000;
/// After a forced change, the source's reports are ignored this long (ms): they may be older.
const FORCE_SETTLE_MS: u64 = 4000;
/// Noon, sunny: the server's world before anyone says otherwise (`server` mode).
pub const DEFAULT_WEATHER: u32 = 0x614A_1F91;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorldMode {
    Off,
    /// A player's game is the source.
    Host,
    /// The server keeps the clock and weather.
    Server,
}

impl WorldMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "0" | "off" | "false" | "no" => Some(Self::Off),
            "1" | "host" | "player" | "on" | "true" | "yes" => Some(Self::Host),
            "server" => Some(Self::Server),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Host => "host",
            Self::Server => "server",
        }
    }
}

/// A player as the election sees it.
#[derive(Debug, Clone, Copy)]
pub struct Candidate {
    pub id: u16,
    /// Joined from this machine (the listen server's own player).
    pub local: bool,
    /// Takes part in the sync (`world_sync = 1` in its vimp.ini).
    pub willing: bool,
}

#[derive(Debug, Clone)]
pub struct WorldSync {
    pub mode: WorldMode,
    pub state: Option<WorldState>,
    /// The source player (SERVER_ID: none, or the server itself).
    pub source: u16,
    /// Seconds a weather change takes in the other games.
    pub transition: f32,
    /// Real ms per game minute (`server` mode).
    pub ms_per_minute: u32,
    /// Set by a script or the console, not yet sent: the source applies it too.
    pub forced: bool,
    /// Something worth sending at once (weather, pause, source).
    pub dirty: bool,
    pub last_sent_ms: u64,
    last_advance_ms: Option<u64>,
    /// Game-time milliseconds not yet a whole second (`server` mode).
    carry: u64,
    ignore_reports_until_ms: u64,
    /// `host` mode before the source's first report: what server.cfg, scripts or the console
    /// set, laid over that report (nothing else is invented).
    pending: Pending,
}

#[derive(Debug, Clone, Copy, Default)]
struct Pending {
    weather: Option<u32>,
    day_seconds: Option<u32>,
    paused: Option<bool>,
}

impl Pending {
    fn any(&self) -> bool {
        self.weather.is_some() || self.day_seconds.is_some() || self.paused.is_some()
    }
    fn lay_over(&self, st: &mut WorldState) {
        if let Some(w) = self.weather {
            st.weather = w;
        }
        if let Some(s) = self.day_seconds {
            st.set_day_seconds(s);
        }
        if let Some(p) = self.paused {
            st.paused = p;
        }
    }
}

impl Default for WorldSync {
    fn default() -> Self {
        Self::new(WorldMode::Host)
    }
}

impl WorldSync {
    pub fn new(mode: WorldMode) -> Self {
        let state = (mode == WorldMode::Server).then(|| WorldState { hours: 12, weather: DEFAULT_WEATHER, ..Default::default() });
        Self {
            mode,
            state,
            source: SERVER_ID,
            transition: 15.0,
            ms_per_minute: 2000,
            forced: false,
            dirty: true,
            last_sent_ms: 0,
            last_advance_ms: None,
            carry: 0,
            ignore_reports_until_ms: 0,
            pending: Pending::default(),
        }
    }

    /// The state to change, or None: `host` mode with nothing reported yet (the change waits in
    /// `pending`).
    fn state_mut(&mut self) -> Option<&mut WorldState> {
        if self.state.is_none() && self.mode == WorldMode::Host {
            return None;
        }
        Some(self.state.get_or_insert(WorldState { hours: 12, weather: DEFAULT_WEATHER, ..Default::default() }))
    }

    fn forced_change(&mut self, now_ms: u64) {
        self.forced = true;
        self.dirty = true;
        self.ignore_reports_until_ms = now_ms + FORCE_SETTLE_MS;
    }

    /// A script's or the console's weather.
    pub fn set_weather(&mut self, weather: u32, transition: Option<f32>, now_ms: u64) {
        if let Some(t) = transition {
            self.transition = t.clamp(0.0, 600.0);
        }
        match self.state_mut() {
            Some(st) => st.weather = weather,
            None => return self.pending.weather = Some(weather),
        }
        self.forced_change(now_ms);
    }

    /// A script's or the console's clock.
    pub fn set_clock(&mut self, h: u32, m: u32, s: u32, now_ms: u64) {
        let secs = h * 3600 + m * 60 + s;
        match self.state_mut() {
            Some(st) => st.set_day_seconds(secs),
            None => return self.pending.day_seconds = Some(secs),
        }
        self.carry = 0;
        self.forced_change(now_ms);
    }

    pub fn set_paused(&mut self, paused: bool, now_ms: u64) {
        match self.state_mut() {
            Some(st) => st.paused = paused,
            None => return self.pending.paused = Some(paused),
        }
        self.forced_change(now_ms);
    }

    /// The source's game says this. Taken only from the source, in `host` mode.
    pub fn report(&mut self, from: u16, st: WorldState, now_ms: u64) -> bool {
        if self.mode != WorldMode::Host || from != self.source || now_ms < self.ignore_reports_until_ms {
            return false;
        }
        if self.state.is_none_or(|old| old.weather != st.weather || old.paused != st.paused) {
            self.dirty = true;
        }
        let mut st = st;
        if self.pending.any() {
            // What was set before anyone reported: on top of the first report, sent forced so
            // the source's game takes it too.
            self.pending.lay_over(&mut st);
            self.pending = Pending::default();
            self.state = Some(st);
            self.forced_change(now_ms);
            return true;
        }
        self.state = Some(st);
        true
    }

    /// Moves the server's own clock on (`server` mode).
    pub fn advance(&mut self, now_ms: u64) {
        let before = self.last_advance_ms.replace(now_ms);
        if self.mode != WorldMode::Server {
            return;
        }
        let Some(before) = before else { return };
        let per_min = u64::from(self.ms_per_minute.max(1));
        let Some(st) = self.state.as_mut() else { return };
        if st.paused {
            self.carry = 0;
            return;
        }
        // 60 game seconds per `ms_per_minute` real ms.
        self.carry += now_ms.saturating_sub(before) * 60_000 / per_min;
        let secs = self.carry / 1000;
        if secs > 0 {
            self.carry -= secs * 1000;
            let s = st.day_seconds() + secs as u32;
            st.set_day_seconds(s);
        }
    }

    /// Chooses the source (`host` mode): the current one while it can, else a local player, else
    /// the lowest id. True if it changed.
    pub fn elect(&mut self, players: &[Candidate]) -> bool {
        let want = match self.mode {
            WorldMode::Host => {
                if players.iter().any(|p| p.id == self.source && p.willing) {
                    self.source
                } else {
                    let mut c: Vec<&Candidate> = players.iter().filter(|p| p.willing).collect();
                    c.sort_by_key(|p| (!p.local, p.id));
                    c.first().map_or(SERVER_ID, |p| p.id)
                }
            }
            _ => SERVER_ID,
        };
        if want == self.source {
            return false;
        }
        self.source = want;
        self.dirty = true;
        true
    }

    /// The message to send now, if any: on a change, else every [`SEND_MS`]. Marks it sent.
    pub fn due(&mut self, now_ms: u64, anyone: bool) -> Option<ServerMsg> {
        if self.mode == WorldMode::Off || !anyone {
            return None;
        }
        if !self.dirty && now_ms.saturating_sub(self.last_sent_ms) < SEND_MS {
            return None;
        }
        let m = self.message();
        self.last_sent_ms = now_ms;
        self.dirty = false;
        self.forced = false;
        Some(m)
    }

    /// What the world is now (also for a player who just joined).
    pub fn message(&self) -> ServerMsg {
        ServerMsg::World { source: self.source, state: self.state, transition: self.transition, forced: self.forced }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(id: u16, local: bool) -> Candidate {
        Candidate { id, local, willing: true }
    }

    #[test]
    fn the_local_player_is_the_source_and_stays_it() {
        let mut w = WorldSync::new(WorldMode::Host);
        assert!(w.elect(&[cand(1, false), cand(2, true)]));
        assert_eq!(w.source, 2, "the listen server's own player");
        assert!(!w.elect(&[cand(1, true), cand(2, false)]), "kept while it is there");
        assert!(w.elect(&[cand(3, false), cand(1, false)]));
        assert_eq!(w.source, 1, "gone: the lowest id");
        assert!(w.elect(&[Candidate { id: 1, local: false, willing: false }]));
        assert_eq!(w.source, SERVER_ID, "nobody willing: no source");
    }

    #[test]
    fn reports_only_from_the_source() {
        let mut w = WorldSync::new(WorldMode::Host);
        w.elect(&[cand(4, false)]);
        let st = WorldState { hours: 8, weather: 0x54A6_9840, ..Default::default() };
        assert!(!w.report(5, st, 0), "not the source");
        assert!(w.report(4, st, 0));
        assert_eq!(w.state, Some(st));
        // A script's weather wins over the source's next (older) report.
        w.set_weather(0x614A_1F91, Some(5.0), 1000);
        assert!(!w.report(4, st, 2000));
        assert_eq!(w.state.unwrap().weather, 0x614A_1F91);
        let Some(ServerMsg::World { forced: true, transition, .. }) = w.due(2000, true) else { panic!() };
        assert_eq!(transition, 5.0);
        assert!(w.report(4, WorldState { weather: 0x614A_1F91, ..st }, 6000), "reports again after the settle time");
    }

    #[test]
    fn host_mode_holds_changes_for_the_first_report() {
        let mut w = WorldSync::new(WorldMode::Host);
        w.set_weather(0x54A6_9840, None, 0);
        assert!(w.state.is_none(), "no clock or weather invented");
        assert!(w.due(0, true).is_some_and(|m| matches!(m, ServerMsg::World { state: None, forced: false, .. })));
        w.elect(&[cand(1, true)]);
        let st = WorldState { hours: 21, minutes: 30, weather: 0x614A_1F91, ..Default::default() };
        assert!(w.report(1, st, 100));
        let s = w.state.unwrap();
        assert_eq!((s.hours, s.minutes, s.weather), (21, 30, 0x54A6_9840), "the source's clock, the set weather");
        let Some(ServerMsg::World { forced: true, source: 1, .. }) = w.due(100, true) else { panic!("sent forced") };
        assert!(!w.report(1, st, 200), "its older reports are ignored a while");
    }

    #[test]
    fn server_clock_runs_and_pauses() {
        let mut w = WorldSync::new(WorldMode::Server);
        w.set_clock(23, 59, 0, 0);
        w.advance(0);
        w.advance(2000);
        let s = w.state.unwrap();
        assert_eq!((s.hours, s.minutes, s.seconds), (0, 0, 0), "a game minute per 2 s, wrapped at midnight");
        w.set_paused(true, 2000);
        w.advance(10_000);
        assert_eq!(w.state.unwrap().day_seconds(), 0);
        assert!(w.due(10_000, true).is_some());
        assert!(w.due(10_500, true).is_none(), "nothing new: not before SEND_MS");
        assert!(w.due(12_000, true).is_some());
        let mut off = WorldSync::new(WorldMode::Off);
        assert!(off.due(0, true).is_none());
    }
}
