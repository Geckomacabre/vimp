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
