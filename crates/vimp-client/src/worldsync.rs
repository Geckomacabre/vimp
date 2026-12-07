//! Time and weather sync, the client's side (the server's is `vimp_server::worldsync`).
//!
//! - The source (the player the server names, usually the host) reports its game's clock and
//!   weather every couple of seconds, and applies nothing unless a script or the console forced
//!   a change.
//! - Everyone else applies what the server sends: the clock is set when it is more than a game
//!   minute off (so it is not stepped every update), stopped or let run as the world's is; a new
//!   weather comes over `transition` seconds (at once the first time), and the game's own weather
//!   cycle is frozen in between so it does not drift off on its own.
//! - Leaving (or the sync turned off) gives the clock and weather back to the game.

use vimp_proto::{SERVER_ID, WorldState};

use crate::game::Game;

/// The source reports this often (ms).
pub const REPORT_MS: u64 = 2000;
/// Others check their clock and weather this often (ms).
const CHECK_MS: u64 = 1000;
/// A clock further off than this (game seconds) is set.
const CLOCK_SLACK: u32 = 60;
/// The source's clock is taken as stopped when it has not moved for this long (ms).
const STILL_MS: u64 = 1500;
/// A clock that moved more than this (game seconds) between two reports was set, not running
/// (a running one moves about a game minute in [`REPORT_MS`]).
const JUMP_SECS: u32 = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorldConfig {
    /// Apply the server's time and weather (and be a source if chosen); `world_sync` in vimp.ini.
    pub enabled: bool,
}

impl Default for WorldConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// Seconds between two clock readings on a 24 h dial, either way round.
pub fn dial_diff(a: u32, b: u32) -> u32 {
    let d = a.abs_diff(b) % 86_400;
    d.min(86_400 - d)
}

/// The weather a game shows: of (previous, next, blend toward next), the one that dominates.
pub fn shown_weather(prev: u32, next: u32, blend: f32) -> u32 {
    if (blend >= 0.5 && next != 0) || prev == 0 { next } else { prev }
}

/// The weather a game is going to (what the source reports): the next one, so the others start
/// the same change at about the same time.
pub fn heading_weather(prev: u32, next: u32) -> u32 {
    if next != 0 { next } else { prev }
}

#[derive(Debug, Default)]
pub struct WorldClient {
    /// The player the world comes from (SERVER_ID: the server's own, or nobody).
    pub source: u16,
    /// What the server says the world is.
    pub target: Option<WorldState>,
    transition: f32,
    /// Apply even as the source (a script's or the console's change), once.
    forced: bool,
    /// A new message: apply at the next tick.
    fresh: bool,
    /// The weather set here, the game's cycle frozen, the clock stopped here, and the end of a
    /// weather change under way.
    applied_weather: Option<u32>,
    frozen: bool,
    paused: bool,
    transition_until_ms: Option<u64>,
    /// Something of the game's was changed: give it back on leaving.
    touched: bool,
    next_check_ms: u64,
    next_report_ms: u64,
    /// The source's clock last seen moving: (seconds of the day, when).
    last_move: Option<(u32, u64)>,
    last_paused: bool,
    was_source: bool,
}

impl WorldClient {
    pub fn new() -> Self {
        Self { source: SERVER_ID, ..Default::default() }
    }

    pub fn on_message(&mut self, source: u16, state: Option<WorldState>, transition: f32, forced: bool) {
        self.source = source;
        if state.is_some() {
            self.target = state;
        }
        self.transition = transition;
        self.forced |= forced;
        self.fresh = true;
    }

    /// One client frame: returns a report to send (we are the source and it is time).
    pub fn tick(&mut self, g: &mut dyn Game, cfg: &WorldConfig, me: u16, now_ms: u64) -> Option<WorldState> {
        if !cfg.enabled {
            if self.touched {
                self.release(g);
            }
            return None;
        }
        let source = self.source == me;
        if source && !self.was_source {
            // Our game's own cycle runs on from what it shows (the synced world), so nothing
            // jumps: the weather is let go, the clock stays stopped if the world's is.
            if self.frozen {
                g.freeze_weather(false);
                self.frozen = false;
            }
            self.transition_until_ms = None;
            let paused = self.target.is_some_and(|t| t.paused);
            if paused != self.paused {
                g.pause_clock(paused);
                self.paused = paused;
                self.touched = true;
            }
            self.last_paused = paused;
            self.last_move = None;
            self.next_report_ms = 0;
        }
        self.was_source = source;
        if source {
            if self.forced && self.fresh {
                // A script's or the console's change: only what differs from our game is set
                // (a clock more than a minute off, another weather, over the transition).
                self.applied_weather = g.weather().map(|(p, n, _)| heading_weather(p, n));
                self.apply(g, now_ms, false);
            }
            self.forced = false;
            self.fresh = false;
            return self.report(g, now_ms);
        }
        self.forced = false;
        if self.fresh || now_ms >= self.next_check_ms {
            let full = self.fresh;
            self.fresh = false;
            self.next_check_ms = now_ms + CHECK_MS;
            self.apply(g, now_ms, full);
        }
        None
    }

    /// The source's report: its clock (stopped if it has not moved since the last report) and
    /// the weather it is going to.
    fn report(&mut self, g: &mut dyn Game, now_ms: u64) -> Option<WorldState> {
        if now_ms < self.next_report_ms {
            return None;
        }
        let (h, m, s) = g.clock()?;
        self.next_report_ms = now_ms + REPORT_MS;
        let mut st = WorldState { hours: h % 24, minutes: m % 60, seconds: s % 60, ..Default::default() };
        let secs = st.day_seconds();
        st.paused = match self.last_move {
            Some((was, at)) if was == secs => now_ms.saturating_sub(at) >= STILL_MS,
            // A jump (a script set the clock): it says nothing about running; as before.
            Some((was, _)) if dial_diff(was, secs) > JUMP_SECS => self.last_paused,
            Some(_) => false,
            // The first report (just chosen): as the world was.
            None => self.last_paused,
        };
        if self.last_move.is_none_or(|(was, _)| was != secs) {
            self.last_move = Some((secs, now_ms));
        }
        self.last_paused = st.paused;
        st.weather = g.weather().map_or(0, |(p, n, _)| heading_weather(p, n));
        Some(st)
    }

    /// Shows the target: the clock when off by more than a minute (or `full`, a new message, at
    /// more than a few seconds), stopped or running, and the weather.
    fn apply(&mut self, g: &mut dyn Game, now_ms: u64, full: bool) {
        let Some(t) = self.target else { return };
        let slack = if full { 5 } else { CLOCK_SLACK };
        match g.clock() {
            Some((h, m, s)) => {
                let cur = WorldState { hours: h % 24, minutes: m % 60, seconds: s % 60, ..Default::default() };
                if dial_diff(cur.day_seconds(), t.day_seconds()) > slack {
                    g.set_clock(t.hours, t.minutes, t.seconds);
                    self.touched = true;
                }
            }
            None if full => {
                g.set_clock(t.hours, t.minutes, t.seconds);
                self.touched = true;
            }
            None => {}
        }
        if t.paused != self.paused {
            g.pause_clock(t.paused);
            self.paused = t.paused;
            self.touched = true;
        }
        if t.weather == 0 {
            return;
        }
        if self.applied_weather != Some(t.weather) {
            if self.applied_weather.is_none() || self.transition <= 0.0 {
                g.set_weather(t.weather, 0.0);
                g.freeze_weather(true);
                self.frozen = true;
                self.transition_until_ms = None;
            } else {
                // The scripts let the cycle go before a weather change over time.
                g.freeze_weather(false);
                g.set_weather(t.weather, self.transition);
                self.frozen = false;
                self.transition_until_ms = Some(now_ms + (self.transition * 1000.0) as u64 + 1000);
            }
            self.applied_weather = Some(t.weather);
            self.touched = true;
        } else if let Some(until) = self.transition_until_ms {
            if now_ms >= until {
                g.freeze_weather(true);
                self.frozen = true;
                self.transition_until_ms = None;
            }
        } else if let Some((p, n, b)) = g.weather()
            && shown_weather(p, n, b) != t.weather
            && n != t.weather
        {
            // Changed here (a mission, another plugin): back to the world's.
            g.set_weather(t.weather, 0.0);
            g.freeze_weather(true);
            self.frozen = true;
        }
    }

    /// Gives the clock and weather back to the game.
    pub fn release(&mut self, g: &mut dyn Game) {
        if self.touched {
            g.release_world();
        }
        self.touched = false;
        self.frozen = false;
        self.paused = false;
        self.applied_weather = None;
        self.transition_until_ms = None;
    }

    /// Left the server: the game's own again, and nothing known.
    pub fn reset(&mut self, g: &mut dyn Game) {
        self.release(g);
        *self = Self::new();
    }

    pub fn frozen(&self) -> bool {
        self.frozen
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dial_and_shown_weather() {
        assert_eq!(dial_diff(10, 86_390), 20, "across midnight");
        assert_eq!(dial_diff(3600, 7200), 3600);
        assert_eq!(shown_weather(1, 2, 0.2), 1);
        assert_eq!(shown_weather(1, 2, 0.7), 2);
        assert_eq!(shown_weather(0, 2, 0.0), 2, "no previous: the next");
    }

    #[test]
    fn the_source_reports_a_stopped_clock() {
        use crate::stub::StubGame;
        let mut g = StubGame::new(1, [0.0; 3]);
        let mut w = WorldClient::new();
        w.on_message(7, None, 15.0, false);
        let cfg = WorldConfig::default();
        let r = w.tick(&mut g, &cfg, 7, 0).expect("the source reports at once");
        assert_eq!((r.hours, r.paused, r.weather), (12, false, 0x614A_1F91));
        assert!(w.tick(&mut g, &cfg, 7, 100).is_none(), "not before REPORT_MS");
        assert!(w.tick(&mut g, &cfg, 7, REPORT_MS).unwrap().paused, "unchanged for 2 s: stopped");
        // Set by a script while stopped: still stopped; then running.
        g.clock = Some((18, 0, 0));
        assert!(w.tick(&mut g, &cfg, 7, 2 * REPORT_MS).unwrap().paused);
        g.clock = Some((18, 1, 0));
        assert!(!w.tick(&mut g, &cfg, 7, 3 * REPORT_MS).unwrap().paused);
        assert!(g.weather_sets.is_empty() && g.clock_sets.is_empty(), "nothing applied in the source's game");
    }
}
