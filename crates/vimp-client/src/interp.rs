//! Snapshot interpolation: remote states are shown `delay` ms in the past, between the two
//! samples around that time, and extrapolated (briefly) from the velocity past the newest.
//! Sender clocks are mapped to ours by the smallest (local - sender) offset seen, which
//! tracks the fastest packet and so absorbs jitter.

use std::collections::VecDeque;

use vimp_proto::{EntityState, PlayerState};

pub trait Sample: Copy {
    fn time(&self) -> u32;
    /// Between `a` (t = 0) and `b` (t = 1).
    fn lerp(a: &Self, b: &Self, t: f32) -> Self;
    /// `self` moved on by `dt` seconds of its velocity.
    fn extrapolate(&self, dt: f32) -> Self;
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t)]
}

/// Angle lerp the short way round (radians).
pub fn lerp_angle(a: f32, b: f32, t: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    let mut d = (b - a) % TAU;
    if d > PI {
        d -= TAU;
    } else if d < -PI {
        d += TAU;
    }
    let r = a + d * t;
    // Keep it in (-PI, PI].
    let mut r = r % TAU;
    if r > PI {
        r -= TAU;
    } else if r <= -PI {
        r += TAU;
    }
    r
}

impl Sample for PlayerState {
    fn time(&self) -> u32 {
        self.time_ms
    }
    fn lerp(a: &Self, b: &Self, t: f32) -> Self {
        let mut s = if t < 0.5 { *a } else { *b };
        s.pos = lerp3(a.pos, b.pos, t);
        s.vel = lerp3(a.vel, b.vel, t);
        s.aim = lerp3(a.aim, b.aim, t);
        s.heading = lerp_angle(a.heading, b.heading, t);
        s.speed = lerp(a.speed, b.speed, t);
        s.time_ms = a.time_ms.wrapping_add(((b.time_ms.wrapping_sub(a.time_ms)) as f32 * t) as u32);
        s
    }
    fn extrapolate(&self, dt: f32) -> Self {
        let mut s = *self;
        for i in 0..3 {
            s.pos[i] += s.vel[i] * dt;
        }
        s.time_ms = s.time_ms.wrapping_add((dt * 1000.0) as u32);
        s
    }
}

impl Sample for EntityState {
    fn time(&self) -> u32 {
        self.time_ms
    }
    fn lerp(a: &Self, b: &Self, t: f32) -> Self {
        EntityState {
            time_ms: a.time_ms.wrapping_add(((b.time_ms.wrapping_sub(a.time_ms)) as f32 * t) as u32),
            pos: lerp3(a.pos, b.pos, t),
            rot: [lerp_angle(a.rot[0], b.rot[0], t), lerp_angle(a.rot[1], b.rot[1], t), lerp_angle(a.rot[2], b.rot[2], t)],
            vel: lerp3(a.vel, b.vel, t),
            // Health and flags: the newer sample's once halfway.
            ..if t < 0.5 { *a } else { *b }
        }
    }
    fn extrapolate(&self, dt: f32) -> Self {
        let mut s = *self;
        for i in 0..3 {
            s.pos[i] += s.vel[i] * dt;
        }
        s.time_ms = s.time_ms.wrapping_add((dt * 1000.0) as u32);
        s
    }
}

/// Longest extrapolation past the newest sample.
pub const MAX_EXTRAPOLATE_MS: i64 = 250;

#[derive(Debug, Clone)]
pub struct Buffer<S: Sample> {
    samples: VecDeque<S>,
    /// local ms - sender ms (smallest seen, relaxed slowly).
    offset: Option<i64>,
    pub delay_ms: i64,
}

impl<S: Sample> Buffer<S> {
    pub fn new(delay_ms: i64) -> Self {
        Self { samples: VecDeque::new(), offset: None, delay_ms }
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn latest(&self) -> Option<&S> {
        self.samples.back()
    }

    /// Adds a sample received at local time `now_ms`. Older-than-newest samples are dropped.
    pub fn push(&mut self, s: S, now_ms: u64) {
        let sender = i64::from(s.time());
        let off = now_ms as i64 - sender;
        self.offset = Some(match self.offset {
            // A big jump (sender restarted its clock, wrap): start over.
            Some(o) if (off - o).abs() > 5_000 => {
                self.samples.clear();
                off
            }
            // Faster packets lower it at once; it creeps up 1 ms a sample so drift is followed.
            Some(o) => off.min(o + 1),
            None => off,
        });
        if let Some(last) = self.samples.back()
            && s.time() <= last.time()
        {
            return;
        }
        self.samples.push_back(s);
        while self.samples.len() > 32 {
            self.samples.pop_front();
        }
    }

    /// The state to show at local time `now_ms`.
    pub fn sample(&mut self, now_ms: u64) -> Option<S> {
        let off = self.offset?;
        let t = now_ms as i64 - off - self.delay_ms;
        let first = *self.samples.front()?;
        if t <= i64::from(first.time()) {
            return Some(first);
        }
        // Drop samples older than the pair around t (keep one before it).
        while self.samples.len() >= 2 && i64::from(self.samples[1].time()) <= t {
            self.samples.pop_front();
        }
        let a = self.samples[0];
        match self.samples.get(1) {
            Some(b) => {
                let span = (i64::from(b.time()) - i64::from(a.time())).max(1) as f32;
                let k = ((t - i64::from(a.time())) as f32 / span).clamp(0.0, 1.0);
                Some(S::lerp(&a, b, k))
            }
            None => {
                let ahead = (t - i64::from(a.time())).clamp(0, MAX_EXTRAPOLATE_MS);
                Some(a.extrapolate(ahead as f32 / 1000.0))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(t: u32, x: f32) -> PlayerState {
        PlayerState { time_ms: t, pos: [x, 0.0, 0.0], vel: [10.0, 0.0, 0.0], ..Default::default() }
    }

    #[test]
    fn interpolates_between_samples() {
        let mut b = Buffer::new(100);
        // Sender clock starts at 5000; ours receives each 20 ms later (constant latency).
        for i in 0..5u32 {
            b.push(st(5000 + i * 50, i as f32 * 0.5), u64::from(1000 + i * 50 + 20));
        }
        // Local 1220 -> sender 1220 - (-3980) - 100 = 5100: exactly sample 2.
        let s = b.sample(1220).unwrap();
        assert!((s.pos[0] - 1.0).abs() < 1e-4, "{:?}", s.pos);
        // Halfway between samples 2 and 3.
        let s = b.sample(1245).unwrap();
        assert!((s.pos[0] - 1.25).abs() < 1e-4, "{:?}", s.pos);
    }

    #[test]
    fn extrapolates_a_little_then_holds() {
        let mut b = Buffer::new(0);
        b.push(st(0, 0.0), 1000);
        let s = b.sample(1100).unwrap();
        assert!((s.pos[0] - 1.0).abs() < 1e-3, "100 ms at 10 m/s: {:?}", s.pos);
        let s = b.sample(5000).unwrap();
        assert!((s.pos[0] - 2.5).abs() < 1e-3, "capped at 250 ms: {:?}", s.pos);
    }

    #[test]
    fn jitter_does_not_go_backwards() {
        let mut b = Buffer::new(100);
        let arrivals = [30u64, 45, 140, 160, 230, 260, 330, 380];
        for (i, at) in arrivals.iter().enumerate() {
            b.push(st(i as u32 * 50, i as f32), 1000 + at);
        }
        let mut last = f32::MIN;
        for now in (1100..1500).step_by(10) {
            let x = b.sample(now).unwrap().pos[0];
            assert!(x >= last - 1e-4, "monotonic: {x} after {last}");
            last = x;
        }
        // An old sample after a newer one is ignored.
        b.push(st(10, -100.0), 1500);
        assert!(b.latest().unwrap().pos[0] >= 7.0);
    }

    #[test]
    fn angles_take_the_short_way() {
        use std::f32::consts::PI;
        let a = lerp_angle(PI - 0.1, -PI + 0.1, 0.5);
        assert!((a.abs() - PI).abs() < 1e-4, "{a}");
        assert!((lerp_angle(0.0, 1.0, 0.5) - 0.5).abs() < 1e-6);
    }
}
