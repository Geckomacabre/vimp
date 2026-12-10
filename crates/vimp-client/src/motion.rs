//! How remote players and replica vehicles are moved, kept apart from the game so it can be
//! tested: gaits from speed, the on-foot goal, jump detection on the sender, and the
//! velocity-with-correction steering of vehicles someone else drives.
//!
//! Every behaviour here can be turned off in vimp.ini (see [`MotionConfig`]); `place` mode and
//! `vehicle_smoothing = 0` are vimp's original set-the-position-every-frame behaviour.

use vimp_proto::{EntityState, PlayerState};

use crate::interp::lerp_angle;

/// How remote players on foot are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteMotion {
    /// Tasked toward their position, so the game's locomotion animates them (default).
    Tasks,
    /// Position, heading and velocity set every frame (vimp's original behaviour: gliding).
    Place,
}

impl RemoteMotion {
    pub fn parse(s: &str) -> Self {
        if s.trim().eq_ignore_ascii_case("place") { Self::Place } else { Self::Tasks }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionConfig {
    pub remote_motion: RemoteMotion,
    /// Tasks mode: a remote ped is re-tasked this often (ms).
    pub task_interval_ms: u64,
    /// Tasks mode: snap (teleport) a remote ped this far from where it should be (m).
    pub ped_snap: f32,
    /// Tasks mode: the goal is this many seconds ahead along the velocity.
    pub lookahead_s: f32,
    /// Below this horizontal speed (m/s) a remote ped stands.
    pub stop_speed: f32,
    /// Walk below this speed, run up to `run_max`, sprint above (m/s).
    pub walk_max: f32,
    pub run_max: f32,
    /// Jumps: detected on the sender and replayed with TASK_JUMP on receivers.
    pub jumps: bool,
    /// Upward speed (m/s, on foot) that counts as a jump on the sender.
    pub jump_vz: f32,
    /// Vehicles driven by someone else: blended by velocity from their newest state (true, the
    /// default, `vehicle_motion = blend`, see [`vehicle_blend`]); else as `vehicle_smoothing` says.
    pub vehicle_blend: bool,
    /// Without `vehicle_blend`: velocity + correction toward the delayed state (true, `vehicle_motion
    /// = steer`) or placed every frame along the buffer (false, `vehicle_motion = place`).
    pub vehicle_smoothing: bool,
    /// Correction gain (1/s) toward the interpolated position, and its cap (m/s).
    pub vehicle_gain: f32,
    pub vehicle_max_correction: f32,
    /// Snap a replica vehicle this far from where it should be (m).
    pub vehicle_snap: f32,
    /// Fraction of the rotation error closed each frame (0..1).
    pub vehicle_turn: f32,
    /// Also follow the sender's pitch and roll (false: yaw only, physics tilts it).
    pub vehicle_tilt: bool,
    /// A replica in the air (a helicopter or plane flying) has its gravity off, so it holds the
    /// height its owner's updates give it instead of falling between them and being put back.
    pub vehicle_air_hold: bool,
    /// Turn a replica's wheels to the steering its turn rate implies.
    pub vehicle_steer: bool,
    /// Interpolation delay grows to the sender's real update spacing (see interp::Buffer).
    pub adaptive_delay: bool,
    /// Stance and ragdoll (`stance_sync`, off by default): send your crouch and falls, and make
    /// others' copies crouch, fall when their player falls and get up when they do.
    pub stance: bool,
}

impl Default for MotionConfig {
    fn default() -> Self {
        Self {
            remote_motion: RemoteMotion::Tasks,
            task_interval_ms: 150,
            ped_snap: 3.0,
            lookahead_s: 0.6,
            stop_speed: 0.4,
            walk_max: 2.5,
            run_max: 6.0,
            jumps: true,
            jump_vz: 2.5,
            stance: false,
            vehicle_blend: true,
            vehicle_smoothing: false,
            vehicle_gain: 2.0,
            vehicle_max_correction: 6.0,
            vehicle_snap: 4.0,
            vehicle_turn: 0.25,
            vehicle_tilt: true,
            vehicle_air_hold: true,
            vehicle_steer: true,
            adaptive_delay: true,
        }
    }
}

/// GTA's move blend ratios, as the title's scripts pass them (TASK_GO_STRAIGHT_TO_COORD's
/// block +0x10: 1.0, 2.0, 3.0).
pub const WALK: f32 = 1.0;
pub const RUN: f32 = 2.0;
pub const SPRINT: f32 = 3.0;

pub fn horizontal_speed(v: [f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1]).sqrt()
}

pub fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// The move blend for a sender's state: walk, run or sprint; None when (nearly) stopped.
pub fn gait(cfg: &MotionConfig, s: &PlayerState) -> Option<f32> {
    let v = horizontal_speed(s.vel);
    if v < cfg.stop_speed {
        None
    } else if s.has(vimp_proto::flags::SPRINTING) || v > cfg.run_max {
        Some(SPRINT)
    } else if v > cfg.walk_max {
        Some(RUN)
    } else {
        Some(WALK)
    }
}

/// Where to send a moving remote ped: a little ahead of its shown position along its velocity
/// (horizontal; the ground decides the height).
pub fn ped_goal(cfg: &MotionConfig, s: &PlayerState) -> [f32; 3] {
    [s.pos[0] + s.vel[0] * cfg.lookahead_s, s.pos[1] + s.vel[1] * cfg.lookahead_s, s.pos[2]]
}

/// How far a moving remote ped may fall behind along its path, in seconds of its speed, before
/// it is teleported (on top of `ped_snap`). A running ped trails by 1-3 m (the delay, the game's
/// own acceleration): a flat 3 m teleported runners every second or so (2026-12-08).
pub const FOOT_SLACK_S: f32 = 0.6;
/// The most a moving ped may trail before it is teleported (m).
pub const FOOT_SLACK_MAX: f32 = 8.0;
/// Behind (or ahead) by more than this (m) along its path: a gait faster (or slower) to close it.
pub const FOOT_CATCH_UP: f32 = 1.0;
/// Off by more than `ped_snap` this long (ms): stuck (a wall, a fence): teleported.
pub const FOOT_STUCK_MS: u64 = 2000;

/// What a remote ped on foot does this tick: where it should be against where it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FootPlan {
    /// How far behind along its path (m; negative ahead) and to the side (m).
    pub behind: f32,
    pub side: f32,
    /// Off by enough to be teleported now.
    pub snap: bool,
    /// The gait to move at (None: stand), with catch-up.
    pub blend: Option<f32>,
}

/// `t` the state to show, `cur` the ped's position here.
pub fn foot_plan(cfg: &MotionConfig, t: &PlayerState, cur: [f32; 3]) -> FootPlan {
    let d = [t.pos[0] - cur[0], t.pos[1] - cur[1]];
    let speed = horizontal_speed(t.vel);
    let base = gait(cfg, t);
    let (behind, side) = if speed > cfg.stop_speed {
        let dir = [t.vel[0] / speed, t.vel[1] / speed];
        let along = d[0] * dir[0] + d[1] * dir[1];
        (along, (d[0] * dir[1] - d[1] * dir[0]).abs())
    } else {
        (0.0, d[0].hypot(d[1]))
    };
    let err = dist(t.pos, cur);
    let slack = if base.is_some() && behind > 0.0 { (speed * FOOT_SLACK_S).min(FOOT_SLACK_MAX - cfg.ped_snap).max(0.0) } else { 0.0 };
    let snap = side > cfg.ped_snap || err > cfg.ped_snap + slack || (t.pos[2] - cur[2]).abs() > cfg.ped_snap;
    let blend = base.map(|b| {
        if behind > FOOT_CATCH_UP {
            (b + 1.0).min(SPRINT)
        } else if behind < -FOOT_CATCH_UP {
            (b - 1.0).max(WALK)
        } else {
            b
        }
    });
    FootPlan { behind, side, snap, blend }
}

/// A crouched copy standing still is told to duck for this long ...
pub const DUCK_MS: u32 = 2600;
/// ... again this often (a timed duck, re-issued, as ReVIved-MP's A102 holds a crouched body).
pub const DUCK_EVERY_MS: u64 = 2000;

/// A copy whose player stands still, off the spot by more than this (m) for [`STAND_OFF_MS`], is
/// put there. Walking back (above 0.6 m) fails when something is in the way, and the stuck rule
/// only counts above `ped_snap` (3 m), so a blocked copy could stand 1-3 m off for good. After
/// ReVIved-MP's A99 (DerpyLeader): a standing body more than 1.5 m off for 1.2 s is placed.
pub const STAND_OFF_M: f32 = 1.5;
pub const STAND_OFF_MS: u64 = 1200;
/// A copy aiming is turned to its aim only this near its player's spot (m): further, turning it
/// every frame fights its walk task and it walks off the wrong way (their A99, the same fault).
pub const AIM_TURN_M: f32 = 1.0;

/// [`STAND_OFF_M`] over time.
#[derive(Debug, Clone, Copy, Default)]
pub struct StandRule {
    since: Option<u64>,
}

impl StandRule {
    /// `standing`: its player stands still (and the copy is up). True: place it now.
    pub fn update(&mut self, standing: bool, err: f32, now_ms: u64) -> bool {
        if !standing || err <= STAND_OFF_M {
            self.since = None;
            return false;
        }
        let since = *self.since.get_or_insert(now_ms);
        if now_ms.saturating_sub(since) >= STAND_OFF_MS {
            self.since = None;
            return true;
        }
        false
    }
}

/// A copy on foot at another height than its player (they stand on a car, a wall, a roof the copy
/// walked around or under): put at its player's spot once it has been off for a while, and kept
/// there while its player stands if that happens twice in a row (what it should stand on is not
/// there in this game). After ReVIved-MP's A102 (DerpyLeader): 0.45 m for 0.4 s within 3 m,
/// pinned on a second fix within 2 s; a body on a car roof then matched its player's height.
#[derive(Debug, Clone, Copy, Default)]
pub struct HeightRule {
    off_since: Option<u64>,
    last_fix: Option<u64>,
    pub pinned: bool,
}

impl HeightRule {
    pub const OFF_M: f32 = 0.45;
    pub const OFF_MS: u64 = 400;
    pub const NEAR_M: f32 = 3.0;
    pub const AGAIN_MS: u64 = 2000;
    /// A pinned copy is put back once this far off (m, height or ground).
    pub const PIN_SLACK_M: f32 = 0.15;
    pub const PIN_SLACK_GROUND_M: f32 = 0.3;

    /// Whether to put the copy at its player's spot now. `airborne`: its player jumps, climbs or
    /// falls; `speed`: its player's ground speed; `dz`, `ground`: the copy's height and ground
    /// distance from its player.
    pub fn update(&mut self, airborne: bool, speed: f32, dz: f32, ground: f32, now_ms: u64) -> bool {
        if airborne || speed > 0.5 {
            self.pinned = false;
        }
        // Only while its player stands: a copy trailing on stairs or a slope is lower by itself.
        if !airborne && speed <= 0.5 && dz > Self::OFF_M && ground < Self::NEAR_M {
            self.off_since.get_or_insert(now_ms);
        } else {
            self.off_since = None;
        }
        let fix = self.off_since.is_some_and(|s| now_ms.saturating_sub(s) >= Self::OFF_MS);
        if fix {
            self.pinned = self.last_fix.is_some_and(|t| now_ms.saturating_sub(t) < Self::AGAIN_MS) && speed <= 0.5;
            self.last_fix = Some(now_ms);
            self.off_since = None;
            return true;
        }
        self.pinned && (dz > Self::PIN_SLACK_M || ground > Self::PIN_SLACK_GROUND_M)
    }
}

/// Sender side: a jump from the local player's motion (IS_PED_JUMPING never reads true on this
/// build). The flag is held for `HOLD_MS` so a lost packet does not lose the jump.
#[derive(Debug, Clone, Copy, Default)]
pub struct JumpDetector {
    until_ms: u64,
    last_start_ms: Option<u64>,
}

impl JumpDetector {
    pub const HOLD_MS: u64 = 300;
    /// No new jump this soon after one started (the rise of the same jump).
    pub const REARM_MS: u64 = 700;

    /// True while the JUMPING flag should be sent.
    pub fn update(&mut self, cfg: &MotionConfig, vel: [f32; 3], in_vehicle: bool, now_ms: u64) -> bool {
        if !cfg.jumps {
            return false;
        }
        let rearmed = self.last_start_ms.is_none_or(|t| now_ms.saturating_sub(t) >= Self::REARM_MS);
        if !in_vehicle && vel[2] > cfg.jump_vz && rearmed {
            self.last_start_ms = Some(now_ms);
            self.until_ms = now_ms + Self::HOLD_MS;
        }
        now_ms < self.until_ms
    }
}

/// The velocity to give a replica vehicle: the sender's, plus a proportional correction toward
/// where it should be, capped.
pub fn vehicle_velocity(cfg: &MotionConfig, target: &EntityState, current: [f32; 3]) -> [f32; 3] {
    let mut c = [
        (target.pos[0] - current[0]) * cfg.vehicle_gain,
        (target.pos[1] - current[1]) * cfg.vehicle_gain,
        // Height: half as firm, so the suspension and the road keep the say.
        (target.pos[2] - current[2]) * cfg.vehicle_gain * 0.5,
    ];
    let len = (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt();
    if len > cfg.vehicle_max_correction && len > 0.0 {
        let k = cfg.vehicle_max_correction / len;
        c = [c[0] * k, c[1] * k, c[2] * k];
    }
    [target.vel[0] + c[0], target.vel[1] + c[1], target.vel[2] + c[2]]
}

/// The rotation to set this frame: part of the way from `current` to the target's.
pub fn vehicle_rotation(cfg: &MotionConfig, target: &EntityState, current: Option<[f32; 3]>) -> [f32; 3] {
    let want = if cfg.vehicle_tilt { target.rot } else { [current.map_or(0.0, |c| c[0]), current.map_or(0.0, |c| c[1]), target.rot[2]] };
    match current {
        Some(c) => {
            let k = cfg.vehicle_turn.clamp(0.0, 1.0);
            [lerp_angle(c[0], want[0], k), lerp_angle(c[1], want[1], k), lerp_angle(c[2], want[2], k)]
        }
        None => want,
    }
}

/// [`vehicle_rotation`] for a frame of `dt` seconds: `vehicle_turn` is the fraction closed per
/// 1/60 s, so a 15 fps game turns its replicas as fast as a 60 fps one.
pub fn vehicle_rotation_dt(cfg: &MotionConfig, target: &EntityState, current: Option<[f32; 3]>, dt: f32) -> [f32; 3] {
    let turn = cfg.vehicle_turn.clamp(0.0, 1.0);
    let k = 1.0 - (1.0 - turn).powf((dt * 60.0).max(0.0));
    vehicle_rotation(&MotionConfig { vehicle_turn: k, ..*cfg }, target, current)
}

/// The steering (-1 right .. 1 left) a car turning at the target's yaw rate at its speed has:
/// a bicycle model with a 2.7 m wheelbase and 0.6 rad full lock; reversing steers the other way.
pub fn steer_bias(t: &EntityState) -> f32 {
    let speed = horizontal_speed(t.vel);
    if speed < 1.0 {
        return 0.0;
    }
    let yaw = t.rot[2];
    let forward = [-yaw.sin(), yaw.cos()];
    let dir = if t.vel[0] * forward[0] + t.vel[1] * forward[1] < 0.0 { -1.0 } else { 1.0 };
    let angle = (t.ang_vel[2] * 2.7 / speed).atan() * dir;
    (angle / 0.6).clamp(-1.0, 1.0)
}

/// `vehicle_motion = blend` (default): GTA V's network blender for physical objects
/// (`rage::netBlenderLinInterp` with `CNetBlenderPhysical` / `CNetBlenderVehicle`), ported. The car
/// keeps its physics (suspension, collisions, wheels on this game's road) and is steered by
/// velocity alone: each tick its own velocity is read back and moved a limited step toward the one
/// that puts it where its owner's car will be [`lin::SMOOTH_S`] from now (their newest state carried
/// along its velocity). The step grows while it is off and shrinks once it is close; it is put in
/// place at once only when [`VelocityModeData::pos_max`] off. Its rotation closes a share of its error
/// a frame (more turning fast), within [`lin::ROT_STOP_MS`] of the last update.
///
/// The game runs its blender every frame; vimp's tick may come at 10-30 a second, so everything the
/// game applies per frame is scaled by the tick's length in [`lin::FRAME_S`] frames.
pub mod lin {
    /// The frame the game's per-frame steps are for (s).
    pub const FRAME_S: f32 = 1.0 / 30.0;
    /// Errors under this are left alone (m).
    pub const POS_MIN: f32 = 0.05;
    /// How far ahead of the newest state the target is carried (s).
    pub const PREDICT_MAX_S: f32 = 1.5;
    /// The velocity aimed for reaches where the target will be this far ahead (s).
    pub const SMOOTH_S: f32 = 0.15;
    /// After an update: the time the position is blended toward it, and the time after which the
    /// car is only checked (put in place when [`POP_AFTER`] off) (ms).
    pub const RAMP_MS: u64 = 1500;
    pub const STOP_MS: u64 = 2000;
    pub const POP_AFTER: f32 = 0.5;
    /// The mode's speed limits, squared (m/s): low under, high over; back to normal from high
    /// within [`NORMAL_AGAIN`] m.
    pub const LOW_SPEED_SQ: f32 = 1.0;
    pub const HIGH_SPEED_SQ: f32 = 900.0;
    pub const NORMAL_AGAIN: f32 = 1.0;
    /// Updates that moved less than their velocity says by this share mean a sender dropping frames:
    /// high-speed mode (bigger corrections). Counted only beyond [`FRAME_ERROR_MIN_SQ`].
    pub const FRAME_ERROR: f32 = 0.2;
    pub const FRAME_ERROR_MIN_SQ: f32 = 5.0;
    /// The sender's acceleration is taken from two velocities at most this far apart (ms).
    pub const ACCEL_MAX_GAP_MS: u32 = 200;
    /// Kept from blending backwards: within this error (m) and under this speed squared (m/s).
    pub const NO_BACK_POS: f32 = 0.5;
    pub const NO_BACK_SPEED_SQ: f32 = 1.0;
    /// Rotation: left alone under, set at once over (rad); the share closed per frame, and turning
    /// fast (over [`ROT_FAST_SPEED`] m/s, turning at least [`ROT_FAST_TURN`] rad/s); blended for
    /// [`ROT_STOP_MS`] after an update, then set when more than [`ROT_POP_AFTER`] off.
    pub const ROT_MIN: f32 = 0.01;
    pub const ROT_MAX: f32 = 0.785;
    pub const ROT_SHARE: f32 = 0.1;
    pub const ROT_SHARE_FAST: f32 = 0.25;
    pub const ROT_FAST_SPEED: f32 = 15.0;
    pub const ROT_FAST_TURN: f32 = 0.35;
    pub const ROT_STOP_MS: u64 = 2000;
    pub const ROT_POP_AFTER: f32 = 0.15;
    /// A new update starts an orientation blend when this far off (rad) or the car moves this fast (m/s).
    pub const ROT_START: f32 = 0.05;
    pub const ROT_START_SPEED: f32 = 5.0;
    /// Trailing along its owner's motion may grow by this many seconds of its speed before the car
    /// is put in place (to the side, `pos_max` as before): at 30 m/s the 5 m limit was 0.16 s of
    /// lag and fast replicas were put back a few times a minute (2026-12-08).
    pub const TRAIL_SLACK_S: f32 = 0.25;
    /// The most a car may trail along its motion before it is put in place (m).
    pub const TRAIL_MAX: f32 = 15.0;
    /// The owner's car stands (under this speed squared, m/s) and this one is more than
    /// [`REST_POP`] m off for [`REST_POP_MS`]: put in place. The game pops a car still off once its
    /// blend is over, but here every update (the owner keeps sending while it stands) starts a new
    /// blend, so a parked replica only crept back at the low-speed step: 3.3 m to 0.3 m over two
    /// minutes (2026-12-08).
    pub const REST_SPEED_SQ: f32 = 0.25;
    pub const REST_POP: f32 = 1.0;
    pub const REST_POP_MS: u64 = 1000;
}

/// One mode's velocity limits (the game's `VelocityChangeData`), per game frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VelocityModeData {
    pub min_change: f32,
    pub max_change: f32,
    /// The step grows by this a frame while off by more than `error_increase`, shrinks under `error_decrease`.
    pub change_rate: f32,
    pub error_increase: f32,
    pub error_decrease: f32,
    /// Velocity differences under this (squared) are not corrected.
    pub small_sq: f32,
    /// The most the aimed velocity may differ from the owner's.
    pub max_diff_from_target: f32,
    /// On target: the step toward the owner's velocity.
    pub max_change_to_target: f32,
    /// Put in place when this far off (m).
    pub pos_max: f32,
}

pub const LOW_SPEED: VelocityModeData = VelocityModeData {
    min_change: 0.1,
    max_change: 1.5,
    change_rate: 0.1,
    error_increase: 0.3,
    error_decrease: 0.2,
    small_sq: 0.1,
    max_diff_from_target: 0.5,
    max_change_to_target: 0.5,
    pos_max: 5.0,
};
pub const NORMAL_SPEED: VelocityModeData = VelocityModeData { small_sq: 1.0, max_diff_from_target: 3.0, ..LOW_SPEED };
pub const HIGH_SPEED: VelocityModeData = VelocityModeData { max_diff_from_target: 20.0, max_change_to_target: 4.0, ..NORMAL_SPEED };

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BlendMode {
    Low,
    #[default]
    Normal,
    High,
}

impl BlendMode {
    pub fn data(self) -> &'static VelocityModeData {
        match self {
            BlendMode::Low => &LOW_SPEED,
            BlendMode::Normal => &NORMAL_SPEED,
            BlendMode::High => &HIGH_SPEED,
        }
    }
}

/// A replica car's blender state, kept between ticks.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LinBlend {
    /// The newest update blended toward: sender time (ms), position, velocity; and the one before.
    pub time: Option<u32>,
    pub pos: [f32; 3],
    pub vel: [f32; 3],
    pub prev_time: Option<u32>,
    pub prev_pos: [f32; 3],
    pub prev_vel: [f32; 3],
    /// Local time (ms) the newest update came in (blend start).
    pub since_ms: u64,
    pub blending_pos: bool,
    pub popped_after: bool,
    pub vel_change: f32,
    pub mode: BlendMode,
    /// Blending orientation, since (local ms).
    pub blending_rot: bool,
    pub rot_since_ms: u64,
    /// Off by more than [`lin::REST_POP`] while its owner's stands, since (local ms).
    pub rest_off_since: Option<u64>,
}

/// What [`LinBlend::step`] decided for one tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LinStep {
    /// Where the car should be now (the newest update carried forward), and the distance from it.
    pub target: [f32; 3],
    pub err: f32,
    /// Put it here at once (position and velocity).
    pub warp: Option<([f32; 3], [f32; 3])>,
    /// The velocity to set (None: left as it is).
    pub vel: Option<[f32; 3]>,
    /// The rotation to set (None: left as it is).
    pub rot: Option<[f32; 3]>,
}

fn v_sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn v_add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn v_scale(a: [f32; 3], k: f32) -> [f32; 3] {
    [a[0] * k, a[1] * k, a[2] * k]
}
fn v_dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn v_len2(a: [f32; 3]) -> f32 {
    v_dot(a, a)
}
fn v_norm(a: [f32; 3]) -> [f32; 3] {
    let l = v_len2(a).sqrt();
    if l > 0.0 { v_scale(a, 1.0 / l) } else { [0.0; 3] }
}
fn v_clamp(a: [f32; 3], most: f32) -> [f32; 3] {
    let l2 = v_len2(a);
    if l2 > most * most && l2 > 0.0 { v_scale(a, most / l2.sqrt()) } else { a }
}
fn is_zero(a: [f32; 3]) -> bool {
    a == [0.0; 3]
}

impl LinBlend {
    /// Takes the owner's newest state (sender time `time` ms) at local time `now_ms`; `cur_vel` is the
    /// car's velocity here now (for whether to start an orientation blend). A repeat changes nothing.
    pub fn update(&mut self, time: u32, pos: [f32; 3], vel: [f32; 3], rot_err: f32, cur_vel: [f32; 3], now_ms: u64) {
        if self.time.is_some_and(|t| time <= t) {
            return;
        }
        if let Some(t) = self.time {
            // A sender dropping frames: it moved less than its velocity says (the game's UpdateVelocity).
            let dt = time.wrapping_sub(t) as f32 / 1000.0;
            if dt > 0.0 {
                let moved = v_scale(v_sub(pos, self.pos), 1.0 / dt);
                let least = if v_len2(self.vel) > v_len2(vel) { vel } else { self.vel };
                if !is_zero(least) && v_len2(moved) < v_len2(least) && v_len2(v_sub(moved, least)) > lin::FRAME_ERROR_MIN_SQ {
                    let error = 1.0 - (v_len2(moved).sqrt() / v_len2(least).sqrt()).abs();
                    if error >= lin::FRAME_ERROR {
                        self.mode = BlendMode::High;
                    }
                }
            }
        }
        (self.prev_time, self.prev_pos, self.prev_vel) = (self.time, self.pos, self.vel);
        (self.time, self.pos, self.vel) = (Some(time), pos, vel);
        self.since_ms = now_ms;
        self.blending_pos = true;
        self.popped_after = false;
        if self.vel_change == 0.0 {
            self.vel_change = self.mode.data().min_change;
        }
        if rot_err >= lin::ROT_START || v_len2(cur_vel) >= lin::ROT_START_SPEED * lin::ROT_START_SPEED {
            self.blending_rot = true;
            self.rot_since_ms = now_ms;
        }
    }

    /// The newest state carried `age_s` seconds forward (at most [`lin::PREDICT_MAX_S`]).
    pub fn predicted(&self, age_s: f32) -> [f32; 3] {
        v_add(self.pos, v_scale(self.vel, age_s.clamp(0.0, lin::PREDICT_MAX_S)))
    }

    /// The sender's acceleration from its last two velocities (zero when standing or too far apart).
    fn accel(&self) -> [f32; 3] {
        match (self.time, self.prev_time) {
            (Some(t), Some(p)) if !is_zero(self.vel) && t > p && t - p < lin::ACCEL_MAX_GAP_MS => {
                v_scale(v_sub(self.vel, self.prev_vel), 1000.0 / (t - p) as f32)
            }
            _ => [0.0; 3],
        }
    }

    fn update_mode(&mut self, dist: f32) {
        let s2 = v_len2(self.vel);
        self.mode = if s2 > lin::HIGH_SPEED_SQ {
            BlendMode::High
        } else if s2 <= lin::LOW_SPEED_SQ {
            BlendMode::Low
        } else if self.mode == BlendMode::High && dist > lin::NORMAL_AGAIN {
            BlendMode::High
        } else {
            BlendMode::Normal
        };
    }

    /// One tick: `age_s` how old the newest update is (sender time), `cur`/`cur_vel` the car here,
    /// `dt` this tick's length (s), `now_ms` local time. Position and velocity only; see [`Self::rotation`].
    pub fn step(&mut self, age_s: f32, cur: [f32; 3], cur_vel: [f32; 3], dt: f32, now_ms: u64) -> LinStep {
        let frames = (dt / lin::FRAME_S).clamp(0.25, 8.0);
        let target = self.predicted(age_s);
        let mut dist = v_len2(v_sub(target, cur)).sqrt();
        let mut out = LinStep { target, err: dist, warp: None, vel: None, rot: None };
        if v_len2(self.vel) <= lin::REST_SPEED_SQ && dist > lin::REST_POP {
            let since = *self.rest_off_since.get_or_insert(now_ms);
            if now_ms.saturating_sub(since) >= lin::REST_POP_MS {
                self.rest_off_since = None;
                out.warp = Some((target, self.vel));
                self.blending_pos = false;
                return out;
            }
        } else {
            self.rest_off_since = None;
        }
        let blending_ms = now_ms.saturating_sub(self.since_ms);
        let m = *self.mode.data();
        if blending_ms > lin::RAMP_MS || !self.blending_pos {
            // Past the blend: keep its velocity at the owner's, or put it in place if off.
            if is_zero(self.vel) {
                if dist <= lin::POS_MIN && !is_zero(cur_vel) {
                    out.vel = Some(self.vel);
                }
                self.vel_change = m.min_change;
            }
            if blending_ms < lin::STOP_MS {
                let diff = v_clamp(v_sub(self.vel, cur_vel), m.min_change * frames);
                if v_len2(diff) > m.small_sq {
                    out.vel = Some(v_add(cur_vel, diff));
                }
            } else if dist > lin::POP_AFTER {
                let flat = (v_sub(target, cur)[0].powi(2) + v_sub(target, cur)[1].powi(2)).sqrt();
                if !self.popped_after || flat > lin::POP_AFTER || dist >= m.pos_max {
                    out.warp = Some((target, self.vel));
                    self.blending_pos = false;
                    self.popped_after = true;
                }
            } else {
                out.vel = Some(self.vel);
            }
            if dist >= m.pos_max && is_zero(self.vel) {
                out.warp = Some((self.pos, self.vel));
                self.blending_pos = false;
            }
            return out;
        }
        if self.lost(target, cur, m.pos_max) {
            out.warp = Some((target, self.vel));
            self.blending_pos = false;
            self.update_mode(dist);
            return out;
        }
        if dist > lin::POS_MIN {
            let future = self.predicted(age_s + lin::SMOOTH_S);
            let aimed = v_scale(v_sub(future, cur), 1.0 / lin::SMOOTH_S);
            let aimed = v_add(self.vel, v_clamp(v_sub(aimed, self.vel), m.max_diff_from_target));
            let diff = v_sub(aimed, cur_vel);
            if v_len2(diff) > m.small_sq {
                let mut most = self.vel_change;
                if dist > m.error_increase {
                    self.vel_change = (self.vel_change + m.change_rate * frames).min(m.max_change);
                } else if dist < m.error_decrease {
                    self.vel_change = (self.vel_change - m.change_rate * frames).max(m.min_change);
                }
                if most > m.max_change {
                    most = m.max_change;
                    self.vel_change = most;
                }
                // Follow the owner's own acceleration where it is more than the step.
                let from_updates = v_len2(self.accel()).sqrt() * lin::FRAME_S;
                if from_updates > most {
                    most = from_updates;
                    self.vel_change = most;
                }
                let mut set = v_add(cur_vel, v_clamp(diff, most * frames));
                // Not blended backwards when slow and only slightly off (CNetBlenderVehicle).
                if dist <= lin::NO_BACK_POS && v_len2(cur_vel) <= lin::NO_BACK_SPEED_SQ {
                    let (cn, tn, bn) = (v_norm(cur_vel), v_norm(self.vel), v_norm(set));
                    if v_dot(cn, tn) > 0.0
                        && ((v_len2(self.vel) > 0.01 && v_dot(bn, tn) < 0.0) || (v_len2(cur_vel) > 0.01 && v_dot(bn, cn) < 0.0))
                    {
                        set = [0.0; 3];
                    }
                }
                out.vel = Some(set);
            }
        } else {
            let diff = v_clamp(v_sub(self.vel, cur_vel), m.max_change_to_target * frames);
            if v_len2(diff) > m.small_sq {
                out.vel = Some(v_add(cur_vel, diff));
            }
            self.blending_pos = false;
        }
        dist = dist.max(0.0);
        self.update_mode(dist);
        out
    }

    /// Off by enough to be put in place: `pos_max` to the side or ahead, more while trailing along
    /// its owner's motion ([`lin::TRAIL_SLACK_S`]).
    fn lost(&self, target: [f32; 3], cur: [f32; 3], pos_max: f32) -> bool {
        let d = v_sub(target, cur);
        let dist = v_len2(d).sqrt();
        if dist < pos_max {
            return false;
        }
        let speed = v_len2(self.vel).sqrt();
        if speed < 1.0 {
            return true;
        }
        let dir = v_scale(self.vel, 1.0 / speed);
        let along = v_dot(d, dir);
        let side = v_len2(v_sub(d, v_scale(dir, along))).sqrt();
        let slack = (speed * lin::TRAIL_SLACK_S).min(lin::TRAIL_MAX - pos_max).max(0.0);
        side >= pos_max || along <= 0.0 || dist >= pos_max + slack
    }

    /// The rotation to set this tick (None: left alone): `want` the owner's (pitch, roll, yaw),
    /// `cur` the car's, `turn` its owner's turn rate (rad/s), `speed` its speed here (m/s).
    pub fn rotation(&mut self, want: [f32; 3], cur: [f32; 3], turn: f32, speed: f32, dt: f32, now_ms: u64) -> Option<[f32; 3]> {
        let diffs = [0, 1, 2].map(|i| crate::interp::lerp_angle(0.0, want[i] - cur[i], 1.0).abs());
        let off = diffs.iter().cloned().fold(0.0f32, f32::max);
        if off >= lin::ROT_MAX {
            self.blending_rot = false;
            return Some(want);
        }
        if !self.blending_rot {
            return None;
        }
        if off <= lin::ROT_MIN {
            self.blending_rot = false;
            return None;
        }
        if now_ms.saturating_sub(self.rot_since_ms) > lin::ROT_STOP_MS {
            if off > lin::ROT_POP_AFTER {
                self.blending_rot = false;
                return Some(want);
            }
            return None;
        }
        let share = if speed > lin::ROT_FAST_SPEED && turn.abs() >= lin::ROT_FAST_TURN { lin::ROT_SHARE_FAST } else { lin::ROT_SHARE };
        let k = 1.0 - (1.0 - share).powf((dt / lin::FRAME_S).clamp(0.25, 8.0));
        Some([0, 1, 2].map(|i| crate::interp::lerp_angle(cur[i], want[i], k)))
    }
}

/// Upside down or on its side (roll or pitch past ~70 degrees) while the sender's is not.
pub fn overturned(target: &EntityState, current: Option<[f32; 3]>) -> bool {
    let tipped = |r: [f32; 3]| r[0].abs() > 1.2 || r[1].abs() > 1.2;
    current.is_some_and(|c| tipped(c) && !tipped(target.rot))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vimp_proto::flags;

    /// An owner's car standing at the origin, updates 10 a second, ticks 30 a second, the replica
    /// standing `off` m away: when (ms) it is put in place, if within 3 s.
    fn rest_pop_at(off: f32, owner_vel: [f32; 3]) -> Option<u64> {
        let mut b = LinBlend::default();
        for i in 0..90u64 {
            let now = i * 33;
            if i % 3 == 0 {
                b.update(now as u32, [0.0; 3], owner_vel, 0.0, [0.0; 3], now);
            }
            if b.step(0.0, [off, 0.0, 0.0], [0.0; 3], 0.033, now).warp.is_some() {
                return Some(now);
            }
        }
        None
    }

    #[test]
    fn a_replica_left_off_its_standing_owner_is_put_in_place() {
        // 3 m off a parked car: placed after a second (it used to creep back for minutes).
        assert!(rest_pop_at(3.0, [0.0; 3]).is_some_and(|t| (1000..1100).contains(&t)), "{:?}", rest_pop_at(3.0, [0.0; 3]));
        // Close enough: left to the blend.
        assert_eq!(rest_pop_at(0.6, [0.0; 3]), None);
        // The owner's car moves: the trailing rules apply, not this one.
        assert_eq!(rest_pop_at(3.0, [8.0, 0.0, 0.0]), None);
    }

    fn ps(vel: [f32; 3]) -> PlayerState {
        PlayerState { pos: [10.0, 20.0, 30.0], vel, ..Default::default() }
    }

    #[test]
    fn gaits_from_speed() {
        let c = MotionConfig::default();
        assert_eq!(gait(&c, &ps([0.1, 0.1, 0.0])), None, "standing");
        assert_eq!(gait(&c, &ps([0.0, 0.0, -5.0])), None, "falling straight down is not walking");
        assert_eq!(gait(&c, &ps([1.5, 0.0, 0.0])), Some(WALK));
        assert_eq!(gait(&c, &ps([0.0, 4.0, 0.0])), Some(RUN));
        assert_eq!(gait(&c, &ps([5.0, 5.0, 0.0])), Some(SPRINT));
        let mut s = ps([3.0, 0.0, 0.0]);
        s.flags |= flags::SPRINTING;
        assert_eq!(gait(&c, &s), Some(SPRINT), "the sender's sprint flag wins");
        assert_eq!(RemoteMotion::parse(" Place "), RemoteMotion::Place);
        assert_eq!(RemoteMotion::parse("tasks"), RemoteMotion::Tasks);
        assert_eq!(RemoteMotion::parse(""), RemoteMotion::Tasks);
    }

    #[test]
    fn runners_trailing_along_their_path_catch_up_instead_of_teleporting() {
        let cfg = MotionConfig::default();
        let mut s = ps([5.0, 0.0, 0.0]);
        s.pos = [10.0, 0.0, 0.0];
        // 2.9 m behind at a run: a gait up, not teleported (it was at 3 m flat).
        let p = foot_plan(&cfg, &s, [7.1, 0.0, 0.0]);
        assert!(!p.snap && (p.behind - 2.9).abs() < 1e-4 && p.blend == Some(SPRINT), "{p:?}");
        // 5 m behind at 5 m/s is within 3 + 0.6 * 5.
        assert!(!foot_plan(&cfg, &s, [5.0, 0.0, 0.0]).snap);
        assert!(foot_plan(&cfg, &s, [3.0, 0.0, 0.0]).snap, "7 m behind");
        // The same distance to the side or ahead is lost.
        assert!(foot_plan(&cfg, &s, [10.0, 3.5, 0.0]).snap, "to the side");
        assert!(foot_plan(&cfg, &s, [13.5, 0.0, 0.0]).snap, "ahead");
        // Ahead a little: a gait down.
        assert_eq!(foot_plan(&cfg, &s, [11.5, 0.0, 0.0]).blend, Some(WALK));
        // Standing: 3 m as before.
        let still = PlayerState { pos: [10.0, 0.0, 0.0], ..ps([0.0; 3]) };
        assert!(foot_plan(&cfg, &still, [6.5, 0.0, 0.0]).snap);
        assert_eq!(foot_plan(&cfg, &still, [9.0, 0.0, 0.0]).blend, None);
    }

    #[test]
    fn goal_leads_along_velocity_at_the_same_height() {
        let c = MotionConfig { lookahead_s: 0.5, ..Default::default() };
        let g = ped_goal(&c, &ps([4.0, -2.0, 3.0]));
        assert_eq!(g, [12.0, 19.0, 30.0]);
    }

    #[test]
    fn a_copy_off_its_players_height_is_put_there_then_pinned() {
        let mut h = HeightRule::default();
        // On a roof 1.3 m up, standing: not at once, after 0.4 s.
        assert!(!h.update(false, 0.0, 1.3, 0.5, 0));
        assert!(!h.update(false, 0.0, 1.3, 0.5, 300));
        assert!(h.update(false, 0.0, 1.3, 0.5, 400));
        assert!(!h.pinned, "once: not pinned");
        // Fell off again (nothing to stand on here): fixed again within 2 s, now pinned.
        assert!(!h.update(false, 0.0, 1.3, 0.1, 500));
        assert!(h.update(false, 0.0, 1.3, 0.1, 900));
        assert!(h.pinned);
        assert!(h.update(false, 0.0, 0.2, 0.0, 950), "pinned: kept at the spot");
        assert!(!h.update(false, 0.0, 0.1, 0.1, 1000), "within the slack");
        // Their player walks off or jumps: no longer pinned.
        assert!(!h.update(false, 1.4, 0.2, 0.0, 1100));
        assert!(!h.pinned);
        // Not while airborne, nor far away (that is the snap's work).
        let mut h = HeightRule::default();
        assert!(!h.update(true, 0.0, 2.0, 0.0, 0));
        assert!(!h.update(true, 0.0, 2.0, 0.0, 1000));
        assert!(!h.update(false, 0.0, 2.0, 5.0, 2000));
        assert!(!h.update(false, 0.0, 2.0, 5.0, 3000));
        // Running up a slope, the copy 1.5 m behind and 0.6 m lower: left to its walk.
        let mut h = HeightRule::default();
        for t in (0..3000).step_by(50) {
            assert!(!h.update(false, 5.0, 0.6, 1.5, t), "at {t}");
        }
    }

    #[test]
    fn jumps_are_detected_once_and_held() {
        let c = MotionConfig::default();
        let mut j = JumpDetector::default();
        assert!(!j.update(&c, [3.0, 0.0, 0.5], false, 1000), "running");
        assert!(!j.update(&c, [0.0, 0.0, 4.0], true, 1010), "not in a vehicle");
        assert!(j.update(&c, [0.0, 0.0, 4.5], false, 1020), "the take-off");
        assert!(j.update(&c, [0.0, 0.0, 0.0], false, 1300), "held");
        assert!(!j.update(&c, [0.0, 0.0, -3.0], false, 1330), "over");
        // Still rising 400 ms in: the same jump, not a new one.
        let mut j = JumpDetector::default();
        assert!(j.update(&c, [0.0, 0.0, 5.0], false, 0));
        assert!(!j.update(&c, [0.0, 0.0, 3.0], false, 400));
        assert!(j.update(&c, [0.0, 0.0, 5.0], false, 800), "a second jump");
        let off = MotionConfig { jumps: false, ..Default::default() };
        assert!(!JumpDetector::default().update(&off, [0.0, 0.0, 9.0], false, 0));
    }

    #[test]
    fn vehicle_velocity_corrects_proportionally_and_caps() {
        let c = MotionConfig { vehicle_gain: 2.0, vehicle_max_correction: 6.0, ..Default::default() };
        let t = EntityState { pos: [100.0, 0.0, 10.0], vel: [20.0, 0.0, 0.0], ..Default::default() };
        assert_eq!(vehicle_velocity(&c, &t, [100.0, 0.0, 10.0]), [20.0, 0.0, 0.0], "on track: the sender's velocity");
        let v = vehicle_velocity(&c, &t, [99.0, 0.0, 10.0]);
        assert!((v[0] - 22.0).abs() < 1e-4, "1 m behind: +2 m/s {v:?}");
        let v = vehicle_velocity(&c, &t, [100.0, 0.0, 11.0]);
        assert!((v[2] + 1.0).abs() < 1e-4, "1 m high: down at half gain {v:?}");
        let v = vehicle_velocity(&c, &t, [90.0, 0.0, 10.0]);
        assert!((v[0] - 26.0).abs() < 1e-3, "capped at 6 m/s: {v:?}");
    }

    #[test]
    fn lin_blend_follows_by_velocity_and_ramps_its_step() {
        let mut b = LinBlend::default();
        b.update(1000, [100.0, 0.0, 10.0], [20.0, 0.0, 0.0], 0.0, [20.0, 0.0, 0.0], 0);
        // On track at its owner's speed (carried 0.1 s ahead): nothing to set.
        let s = b.step(0.1, [102.0, 0.0, 10.0], [20.0, 0.0, 0.0], lin::FRAME_S, 10);
        assert!(s.warp.is_none() && s.err < 1e-3 && s.vel.is_none(), "{s:?}");
        // On target the blend ends until the next update.
        assert!(!b.blending_pos);
        b.update(1050, [101.0, 0.0, 10.0], [20.0, 0.0, 0.0], 0.0, [20.0, 0.0, 0.0], 15);
        // Moved 1 m in 50 ms at 20 m/s (a sender keeping up: normal mode). 2 m behind: aims 3 m/s over its owner's speed, reached by a step that starts at 0.1 a frame.
        let s = b.step(0.0, [99.0, 0.0, 10.0], [20.0, 0.0, 0.0], lin::FRAME_S, 20);
        let v = s.vel.unwrap();
        assert!((v[0] - 20.1).abs() < 1e-4, "{s:?}");
        // The step grows 0.1 a frame up to 1.5 while off by more than 0.3 m.
        for i in 0..30 {
            b.step(0.0, [99.0, 0.0, 10.0], [20.0, 0.0, 0.0], lin::FRAME_S, 30 + i);
        }
        assert!((b.vel_change - 1.5).abs() < 1e-4, "{}", b.vel_change);
        let v = b.step(0.0, [99.0, 0.0, 10.0], [20.0, 0.0, 0.0], lin::FRAME_S, 70).vel.unwrap();
        assert!((v[0] - 21.5).abs() < 1e-4, "{v:?}");
        // A tick three frames long moves three frames' worth (capped by what is aimed for).
        let v = b.step(0.0, [99.0, 0.0, 10.0], [20.0, 0.0, 0.0], 3.0 * lin::FRAME_S, 80).vel.unwrap();
        assert!((v[0] - 23.0).abs() < 1e-3, "{v:?}");
        // Its own velocity read back is what is stepped from: slowed by its brakes, pushed back up.
        let v = b.step(0.0, [99.0, 0.0, 10.0], [15.0, 0.0, 0.0], lin::FRAME_S, 90).vel.unwrap();
        assert!((v[0] - 16.5).abs() < 1e-3, "{v:?}");
        // 5 m off or more: put in place.
        let s = b.step(0.0, [90.0, 0.0, 10.0], [20.0, 0.0, 0.0], lin::FRAME_S, 100);
        assert_eq!(s.warp, Some(([101.0, 0.0, 10.0], [20.0, 0.0, 0.0])));
        // Predicted at most 1.5 s ahead.
        assert!((b.predicted(10.0)[0] - 131.0).abs() < 1e-3);
    }

    #[test]
    fn a_fast_car_trailing_its_path_is_blended_not_put_back() {
        let mut b = LinBlend::default();
        // 30 m/s along +y; the car here 7 m behind: blended (5 + 0.25 * 30 = 12.5 m allowed).
        b.update(1000, [0.0, 100.0, 0.0], [0.0, 30.0, 0.0], 0.0, [0.0, 30.0, 0.0], 0);
        let s = b.step(0.0, [0.0, 93.0, 0.0], [0.0, 30.0, 0.0], 1.0 / 30.0, 10);
        assert!(s.warp.is_none() && s.vel.is_some(), "{s:?}");
        // 7 m to the side, or 13 m behind: put in place.
        let mut b2 = b;
        assert!(b2.step(0.0, [7.0, 100.0, 0.0], [0.0, 30.0, 0.0], 1.0 / 30.0, 20).warp.is_some());
        let mut b3 = b;
        assert!(b3.step(0.0, [0.0, 87.0, 0.0], [0.0, 30.0, 0.0], 1.0 / 30.0, 20).warp.is_some());
        // Slow: 5 m as before.
        let mut s = LinBlend::default();
        s.update(1000, [0.0, 100.0, 0.0], [0.0, 0.5, 0.0], 0.0, [0.0; 3], 0);
        assert!(s.step(0.0, [0.0, 94.0, 0.0], [0.0; 3], 1.0 / 30.0, 10).warp.is_some());
    }

    #[test]
    fn lin_blend_settles_a_parked_car_and_modes() {
        let mut b = LinBlend::default();
        b.update(1000, [0.0; 3], [0.0; 3], 0.0, [0.0; 3], 0);
        // 1 m off a standing owner: low-speed mode, moved toward it (aimed 0.5 m/s at most).
        let v = b.step(0.0, [-1.0, 0.0, 0.0], [0.0; 3], lin::FRAME_S, 10).vel.unwrap();
        assert!(v[0] > 0.0 && v[0] <= 0.5 + 1e-4, "{v:?}");
        assert_eq!(b.mode, BlendMode::Low);
        // Fast owners: high-speed mode, back to normal only within 1 m.
        let mut f = LinBlend::default();
        f.update(1000, [0.0; 3], [40.0, 0.0, 0.0], 0.0, [40.0, 0.0, 0.0], 0);
        f.step(0.0, [-2.0, 0.0, 0.0], [40.0, 0.0, 0.0], lin::FRAME_S, 10);
        assert_eq!(f.mode, BlendMode::High);
        f.update(1050, [2.0, 0.0, 0.0], [20.0, 0.0, 0.0], 0.0, [20.0, 0.0, 0.0], 50);
        f.step(0.0, [0.0, 0.0, 0.0], [20.0, 0.0, 0.0], lin::FRAME_S, 60);
        assert_eq!(f.mode, BlendMode::High, "2 m off: stays high");
        f.step(0.0, [1.5, 0.0, 0.0], [20.0, 0.0, 0.0], lin::FRAME_S, 70);
        assert_eq!(f.mode, BlendMode::Normal);
    }

    #[test]
    fn lin_rotation_eases_snaps_and_rests() {
        let mut b = LinBlend::default();
        b.update(1000, [0.0; 3], [0.0; 3], 0.2, [0.0; 3], 0);
        let want = [0.0, 0.0, 0.5];
        let k = b.rotation(want, [0.0, 0.0, 0.3], 0.0, 0.0, lin::FRAME_S, 10).unwrap()[2];
        assert!((k - 0.32).abs() < 1e-4, "a tenth of the error a frame: {k}");
        assert_eq!(b.rotation(want, [0.0, 0.0, 0.495], 0.0, 0.0, lin::FRAME_S, 20), None, "under ROT_MIN: left alone");
        assert_eq!(b.rotation(want, [0.0, 0.0, 0.3], 0.0, 0.0, lin::FRAME_S, 30), None, "blend over until the next update");
        assert_eq!(b.rotation(want, [0.0, 0.0, -1.0], 0.0, 0.0, lin::FRAME_S, 40), Some(want), "over ROT_MAX: set");
        // Turning fast: a quarter a frame.
        b.update(1100, [0.0; 3], [20.0, 0.0, 0.0], 0.2, [20.0, 0.0, 0.0], 100);
        let k = b.rotation(want, [0.0, 0.0, 0.3], 0.5, 20.0, lin::FRAME_S, 110).unwrap()[2];
        assert!((k - 0.35).abs() < 1e-4, "{k}");
    }

    #[test]
    fn rotation_easing_does_not_depend_on_the_frame_rate() {
        let c = MotionConfig { vehicle_turn: 0.25, vehicle_tilt: false, ..Default::default() };
        let t = EntityState { rot: [0.0, 0.0, 1.0], ..Default::default() };
        // One second at 60 fps and at 15 fps end in the same place.
        let mut a = [0.0f32; 3];
        for _ in 0..60 {
            a = vehicle_rotation_dt(&c, &t, Some(a), 1.0 / 60.0);
        }
        let mut b = [0.0f32; 3];
        for _ in 0..15 {
            b = vehicle_rotation_dt(&c, &t, Some(b), 1.0 / 15.0);
        }
        assert!((a[2] - b[2]).abs() < 1e-3, "{a:?} {b:?}");
        let one = vehicle_rotation_dt(&c, &t, Some([0.0; 3]), 1.0 / 60.0);
        assert!((one[2] - 0.25).abs() < 1e-4, "a 60 fps frame closes vehicle_turn: {one:?}");
    }

    #[test]
    fn steering_from_the_turn_rate() {
        // 10 m/s north (yaw 0), turning left at 0.5 rad/s.
        let t = EntityState { vel: [0.0, 10.0, 0.0], ang_vel: [0.0, 0.0, 0.5], ..Default::default() };
        let s = steer_bias(&t);
        assert!(s > 0.1 && s < 1.0, "left: {s}");
        let back = EntityState { vel: [0.0, -5.0, 0.0], ..t };
        assert!(steer_bias(&back) < 0.0, "reversing: the other way");
        assert_eq!(steer_bias(&EntityState { ang_vel: [0.0, 0.0, 1.0], ..Default::default() }), 0.0, "standing");
    }

    #[test]
    fn vehicle_rotation_turns_part_way_the_short_way() {
        use std::f32::consts::PI;
        let c = MotionConfig { vehicle_turn: 0.5, ..Default::default() };
        let t = EntityState { rot: [0.2, 0.0, PI - 0.1], ..Default::default() };
        let r = vehicle_rotation(&c, &t, Some([0.0, 0.0, -PI + 0.1]));
        assert!((r[0] - 0.1).abs() < 1e-5, "{r:?}");
        assert!((r[2].abs() - PI).abs() < 1e-4, "across the wrap, not round the long way: {r:?}");
        assert_eq!(vehicle_rotation(&c, &t, None), t.rot, "nothing to start from: the target");
        let yaw_only = MotionConfig { vehicle_tilt: false, vehicle_turn: 1.0, ..Default::default() };
        let r = vehicle_rotation(&yaw_only, &t, Some([0.05, -0.03, 0.0]));
        assert!((r[0] - 0.05).abs() < 1e-6 && (r[1] + 0.03).abs() < 1e-6, "pitch/roll kept: {r:?}");
        assert!(overturned(&t, Some([3.0, 0.0, 0.0])));
        assert!(!overturned(&t, Some([0.1, 0.1, 0.0])));
        assert!(!overturned(&t, None));
    }

    #[test]
    fn a_standing_copy_off_its_spot_is_placed_after_a_while() {
        let mut r = StandRule::default();
        assert!(!r.update(true, 2.0, 0));
        assert!(!r.update(true, 2.0, STAND_OFF_MS - 1));
        assert!(r.update(true, 2.0, STAND_OFF_MS), "1.5 m+ off for 1.2 s");
        assert!(!r.update(true, 2.0, STAND_OFF_MS + 1), "counted again from the placing");
        // Close enough, or its player moves: the count starts over.
        let mut r = StandRule::default();
        r.update(true, 2.0, 0);
        r.update(true, 1.0, 600);
        assert!(!r.update(true, 2.0, STAND_OFF_MS));
        r.update(false, 2.0, 2 * STAND_OFF_MS);
        assert!(!r.update(true, 2.0, 2 * STAND_OFF_MS + 100));
    }
}
