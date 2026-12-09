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
fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// A move this long between two samples is a teleport, not travel (a plane at full speed covers
/// about 60 m between the sparsest samples): shown as a step at the newer sample, never slid
/// through the world in between.
pub const JUMP_M: f32 = 150.0;
/// Between a dead and a living sample (a respawn), a move this long is a step too.
pub const RESPAWN_JUMP_M: f32 = 10.0;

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
        let d = dist(a.pos, b.pos);
        let respawn = (a.flags ^ b.flags) & vimp_proto::msg::flags::DEAD != 0;
        if d > JUMP_M || (respawn && d > RESPAWN_JUMP_M) {
            return if t < 1.0 { *a } else { *b };
        }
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
        if dist(a.pos, b.pos) > JUMP_M {
            return if t < 1.0 { *a } else { *b };
        }
        EntityState {
            time_ms: a.time_ms.wrapping_add(((b.time_ms.wrapping_sub(a.time_ms)) as f32 * t) as u32),
            pos: lerp3(a.pos, b.pos, t),
            rot: [lerp_angle(a.rot[0], b.rot[0], t), lerp_angle(a.rot[1], b.rot[1], t), lerp_angle(a.rot[2], b.rot[2], t)],
            vel: lerp3(a.vel, b.vel, t),
            ang_vel: lerp3(a.ang_vel, b.ang_vel, t),
            // Health and flags: the newer sample's once halfway.
            ..if t < 0.5 { *a } else { *b }
        }
    }
    fn extrapolate(&self, dt: f32) -> Self {
        let mut s = *self;
        for i in 0..3 {
            s.pos[i] += s.vel[i] * dt;
            // Turning keeps turning: a car in a bend stays in it between sparse updates.
            s.rot[i] = lerp_angle(s.rot[i], s.rot[i] + s.ang_vel[i] * dt, 1.0);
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
    /// Adaptive delay: the delay grows to cover the sender's real update spacing and its
    /// packets' lateness, so a sender at 15 fps (or one sent less often for its distance) is
    /// still interpolated rather than extrapolated (FiveM's clone blending does the same).
    pub adaptive: bool,
    gap_ms: f32,
    late_ms: f32,
}

/// The adaptive delay's ceiling (ms).
pub const MAX_ADAPTIVE_DELAY_MS: f32 = 400.0;

impl<S: Sample> Buffer<S> {
    pub fn new(delay_ms: i64) -> Self {
        Self { samples: VecDeque::new(), offset: None, delay_ms, adaptive: true, gap_ms: 0.0, late_ms: 0.0 }
    }

    /// The delay in use: the configured one, or more for a sparse or jittery sender.
    pub fn effective_delay(&self) -> i64 {
        if !self.adaptive {
            return self.delay_ms;
        }
        let want = (self.gap_ms * 1.5 + self.late_ms * 2.0).min(MAX_ADAPTIVE_DELAY_MS);
        self.delay_ms.max(want as i64)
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
        if let Some(o) = self.offset {
            let late = (off - o).clamp(0, 1000) as f32;
            self.late_ms = self.late_ms * 0.9 + late * 0.1;
        }
        if let Some(last) = self.samples.back()
            && s.time() <= last.time()
        {
            return;
        }
        if let Some(last) = self.samples.back() {
            let gap = (i64::from(s.time()) - i64::from(last.time())).clamp(0, 2000) as f32;
            self.gap_ms = if self.gap_ms == 0.0 { gap } else { self.gap_ms * 0.85 + gap * 0.15 };
        }
        self.samples.push_back(s);
        while self.samples.len() > 32 {
            self.samples.pop_front();
        }
    }

    /// The newest sample and how long ago (ms, sender time) it was sent, at most `max_ms`: for a
    /// blender that predicts from the newest state rather than showing a delayed one.
    pub fn newest_age(&self, now_ms: u64, max_ms: i64) -> Option<(S, i64)> {
        let off = self.offset?;
        let s = *self.samples.back()?;
        Some((s, (now_ms as i64 - off - i64::from(s.time())).clamp(0, max_ms)))
    }

    /// The state to show at local time `now_ms`.
    pub fn sample(&mut self, now_ms: u64) -> Option<S> {
        let off = self.offset?;
        let t = now_ms as i64 - off - self.effective_delay();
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
    fn a_respawn_or_teleport_is_a_step_not_a_slide() {
        // Dead at x = 0, alive again 1 km away: never shown halfway (500 m off, in the ground).
        let dead = PlayerState { flags: vimp_proto::msg::flags::DEAD, ..st(0, 0.0) };
        let alive = st(100, 1000.0);
        assert_eq!(PlayerState::lerp(&dead, &alive, 0.5).pos[0], 0.0);
        assert_eq!(PlayerState::lerp(&dead, &alive, 1.0).pos[0], 1000.0);
        // A short respawn (revived on the spot) still blends.
        let near = st(100, 4.0);
        assert!((PlayerState::lerp(&dead, &near, 0.5).pos[0] - 2.0).abs() < 1e-4);
        // A living teleport (the tp command, a menu) and a car's: steps too.
        assert_eq!(PlayerState::lerp(&st(0, 0.0), &alive, 0.5).pos[0], 0.0);
        let car = |x: f32| EntityState { pos: [x, 0.0, 0.0], ..Default::default() };
        assert_eq!(EntityState::lerp(&car(0.0), &car(800.0), 0.5).pos[0], 0.0);
        assert!((EntityState::lerp(&car(0.0), &car(20.0), 0.5).pos[0] - 10.0).abs() < 1e-4);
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
    fn delay_grows_for_a_sparse_sender() {
        // A sender at ~15 fps (67 ms apart) with packets up to 30 ms late.
        let mut b = Buffer::new(50);
        for i in 0..40u32 {
            let late = [0u64, 30, 10, 25][i as usize % 4];
            b.push(st(i * 67, i as f32), 1000 + u64::from(i) * 67 + late);
        }
        let d = b.effective_delay();
        assert!((100..=200).contains(&d), "{d}");
        // At that delay a sample is always between two received ones (no extrapolation).
        let now = 1000 + 39 * 67 + 30;
        let s = b.sample(now).unwrap();
        assert!(s.pos[0] <= 39.0 + 1e-3, "{:?}", s.pos);
        let mut fixed = Buffer::<PlayerState>::new(50);
        fixed.adaptive = false;
        fixed.push(st(0, 0.0), 0);
        fixed.push(st(67, 1.0), 67);
        assert_eq!(fixed.effective_delay(), 50);
    }

    #[test]
    fn turning_cars_keep_turning_when_extrapolated() {
        let s = EntityState { rot: [0.0, 0.0, 1.0], ang_vel: [0.0, 0.0, 0.5], vel: [10.0, 0.0, 0.0], ..Default::default() };
        let e = s.extrapolate(0.2);
        assert!((e.rot[2] - 1.1).abs() < 1e-5 && (e.pos[0] - 2.0).abs() < 1e-5, "{e:?}");
    }

    #[test]
    fn angles_take_the_short_way() {
        use std::f32::consts::PI;
        let a = lerp_angle(PI - 0.1, -PI + 0.1, 0.5);
        assert!((a.abs() - PI).abs() < 1e-4, "{a}");
        assert!((lerp_angle(0.0, 1.0, 0.5) - 0.5).abs() < 1e-6);
    }
}
