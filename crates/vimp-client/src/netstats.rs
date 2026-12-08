//! What arrives from each other player and each entity they own, and how their copies here fare:
//! for the log (`vimp: net:` lines every 15 s), so sync can be judged by numbers rather than by eye.
//!
//! Per source: distinct updates a second (a repeat of the newest sender time is counted apart), the
//! gaps between their arrivals here and between their sender times (sparse sending against bunching
//! on the way), and for a replica the error between where it is and where it should be, and how often
//! it had to be put there at once (a snap).

use std::collections::BTreeMap;

/// Arrivals from one source.
#[derive(Debug, Clone, Default)]
pub struct Arrivals {
    pub distinct: u32,
    pub repeats: u32,
    last_arrival_ms: Option<u64>,
    last_sender_ms: Option<u32>,
    arrival_gaps: Vec<u32>,
    sender_gaps: Vec<u32>,
    /// A replica: placement error samples (cm) and snaps.
    errors_cm: Vec<u32>,
    pub snaps: u32,
    pub frames: u32,
    /// A blended car: how far behind its target along its owner's motion (cm, negative ahead), and the
    /// share of the velocity set last tick it still had (%).
    behind_cm: Vec<i32>,
    kept_pct: Vec<i32>,
    /// A blended car: how far its heading is from its owner's (tenths of a degree, unsigned).
    yaw_off: Vec<i32>,
}

impl Arrivals {
    pub fn arrived(&mut self, sender_ms: u32, now_ms: u64) {
        if self.last_sender_ms == Some(sender_ms) {
            self.repeats += 1;
            return;
        }
        self.distinct += 1;
        if let Some(l) = self.last_arrival_ms {
            self.arrival_gaps.push(now_ms.saturating_sub(l).min(u64::from(u32::MAX)) as u32);
        }
        if let Some(l) = self.last_sender_ms {
            self.sender_gaps.push(sender_ms.wrapping_sub(l).min(60_000));
        }
        self.last_arrival_ms = Some(now_ms);
        self.last_sender_ms = Some(sender_ms);
    }

    /// One frame of its replica: how far it was from where it should be (m), and whether it was snapped.
    pub fn placed(&mut self, err: f32, snapped: bool) {
        self.frames += 1;
        if err.is_finite() {
            self.errors_cm.push((err * 100.0).clamp(0.0, 1.0e7) as u32);
        }
        if snapped {
            self.snaps += 1;
        }
    }

    /// One tick of a blended car (see [`Arrivals::behind_cm`]).
    pub fn probe(&mut self, behind_m: f32, kept: Option<f32>, yaw_off: Option<f32>) {
        if let Some(y) = yaw_off.filter(|y| y.is_finite()) {
            self.yaw_off.push((y.abs().to_degrees() * 10.0).min(1800.0) as i32);
        }
        if behind_m.is_finite() && behind_m != 0.0 {
            self.behind_cm.push((behind_m * 100.0).clamp(-1.0e6, 1.0e6) as i32);
        }
        if let Some(k) = kept.filter(|k| k.is_finite()) {
            self.kept_pct.push((k * 100.0).clamp(-1000.0, 1000.0) as i32);
        }
    }

    /// One line over `secs` seconds, and a fresh start (the last arrival is kept for the next gap).
    pub fn report(&mut self, secs: f32) -> String {
        let p = |v: &mut Vec<u32>, q: f32| -> u32 {
            if v.is_empty() {
                return 0;
            }
            v.sort_unstable();
            v[((v.len() - 1) as f32 * q).round() as usize]
        };
        let mut s = format!(
            "{:.1}/s ({} repeats); arrival gaps p50 {} p95 {} max {} ms; sender gaps p50 {} p95 {} max {} ms",
            self.distinct as f32 / secs.max(0.001),
            self.repeats,
            p(&mut self.arrival_gaps, 0.5),
            p(&mut self.arrival_gaps, 0.95),
            p(&mut self.arrival_gaps, 1.0),
            p(&mut self.sender_gaps, 0.5),
            p(&mut self.sender_gaps, 0.95),
            p(&mut self.sender_gaps, 1.0),
        );
        if self.frames > 0 {
            s += &format!(
                "; copy off by p50 {} p95 {} max {} cm, {} snaps in {} frames",
                p(&mut self.errors_cm, 0.5),
                p(&mut self.errors_cm, 0.95),
                p(&mut self.errors_cm, 1.0),
                self.snaps,
                self.frames
            );
        }
        let q = |v: &mut Vec<i32>, q: f32| -> i32 {
            v.sort_unstable();
            v[((v.len() - 1) as f32 * q).round() as usize]
        };
        if !self.behind_cm.is_empty() {
            s += &format!(
                "; behind along its motion p5 {} p50 {} p95 {} cm",
                q(&mut self.behind_cm, 0.05),
                q(&mut self.behind_cm, 0.5),
                q(&mut self.behind_cm, 0.95)
            );
        }
        if !self.kept_pct.is_empty() {
            s += &format!(
                "; kept p5 {} p50 {} p95 {} % of the velocity set the tick before",
                q(&mut self.kept_pct, 0.05),
                q(&mut self.kept_pct, 0.5),
                q(&mut self.kept_pct, 0.95)
            );
        }
        if !self.yaw_off.is_empty() {
            let (a, b, c) = (q(&mut self.yaw_off, 0.5), q(&mut self.yaw_off, 0.95), q(&mut self.yaw_off, 1.0));
            s += &format!("; heading off p50 {:.1} p95 {:.1} max {:.1} deg", a as f32 / 10.0, b as f32 / 10.0, c as f32 / 10.0);
        }
        let keep = (self.last_arrival_ms, self.last_sender_ms);
        *self = Self::default();
        (self.last_arrival_ms, self.last_sender_ms) = keep;
        s
    }

    pub fn is_empty(&self) -> bool {
        self.distinct == 0 && self.repeats == 0 && self.frames == 0
    }
}

/// Every source's arrivals.
#[derive(Debug, Clone, Default)]
pub struct NetStats {
    pub players: BTreeMap<u16, Arrivals>,
    pub entities: BTreeMap<u32, Arrivals>,
}

/// How often the client's tick runs and what its parts take (`vimp: tick:` lines every 15 s): a
/// tick that runs a few times a second (2026-12-08: about 5.5/s with the game at 57 fps) sends and
/// places that seldom, however smooth the network.
#[derive(Debug, Clone, Default)]
pub struct TickTimes {
    last_start: Option<std::time::Instant>,
    /// Between the starts of one tick and the next (us).
    gaps_us: Vec<u32>,
    /// A whole tick (us).
    took_us: Vec<u32>,
    /// Per part: total and longest (us).
    parts: BTreeMap<&'static str, (u64, u32)>,
    /// Time the caller reports outside the tick (us), e.g. the plugin's own frame around it.
    pub outside_us: Vec<u32>,
}

impl TickTimes {
    pub fn start(&mut self) -> std::time::Instant {
        let now = std::time::Instant::now();
        if let Some(l) = self.last_start {
            self.gaps_us.push(now.duration_since(l).as_micros().min(u128::from(u32::MAX)) as u32);
        }
        self.last_start = Some(now);
        now
    }

    /// The part `name` ran from `since` to now; returns now, the start of the next part.
    pub fn part(&mut self, name: &'static str, since: std::time::Instant) -> std::time::Instant {
        let now = std::time::Instant::now();
        let us = now.duration_since(since).as_micros().min(u128::from(u32::MAX)) as u32;
        let p = self.parts.entry(name).or_default();
        p.0 += u64::from(us);
        p.1 = p.1.max(us);
        now
    }

    pub fn end(&mut self, started: std::time::Instant) {
        self.took_us.push(started.elapsed().as_micros().min(u128::from(u32::MAX)) as u32);
    }

    pub fn report(&mut self, secs: f32) -> String {
        let p = |v: &mut Vec<u32>, q: f32| -> f32 {
            if v.is_empty() {
                return 0.0;
            }
            v.sort_unstable();
            v[((v.len() - 1) as f32 * q).round() as usize] as f32 / 1000.0
        };
        let n = self.took_us.len();
        let mut s = format!(
            "{:.1}/s; gap between ticks p50 {:.1} p95 {:.1} max {:.1} ms; a tick takes p50 {:.2} p95 {:.2} max {:.2} ms",
            n as f32 / secs.max(0.001),
            p(&mut self.gaps_us, 0.5),
            p(&mut self.gaps_us, 0.95),
            p(&mut self.gaps_us, 1.0),
            p(&mut self.took_us, 0.5),
            p(&mut self.took_us, 0.95),
            p(&mut self.took_us, 1.0),
        );
        if !self.outside_us.is_empty() {
            s += &format!(
                "; around it p50 {:.2} p95 {:.2} max {:.2} ms",
                p(&mut self.outside_us, 0.5),
                p(&mut self.outside_us, 0.95),
                p(&mut self.outside_us, 1.0)
            );
        }
        let mut parts: Vec<_> = self.parts.iter().collect();
        parts.sort_by(|a, b| b.1.0.cmp(&a.1.0));
        s += "; parts (avg/max ms):";
        for (name, (total, max)) in parts {
            s += &format!(" {name} {:.2}/{:.1}", *total as f32 / 1000.0 / n.max(1) as f32, *max as f32 / 1000.0);
        }
        let keep = self.last_start;
        *self = Self::default();
        self.last_start = keep;
        s
    }
}
