//! Detailed vehicle sync (RageCoop's design; see vimp_proto::vehicle).
//!
//! - An owner reads each of its vehicles' switches with every update (`Game::vehicle_switches`)
//!   and its detail about twice a second (`Game::vehicle_detail`); the first detail goes out as
//!   soon as the vehicle has a net id, so a new spawn (VI Menu's included) shows as it is.
//! - The server keeps the last detail of each vehicle and gives it to players who see the
//!   vehicle later (a join).
//! - A receiver keeps the newest detail and what it last applied to the replica, and turns the
//!   difference into [`VehicleOp`]s: nothing is called while nothing changes. A repaired car
//!   (windows or doors whole again: no native un-breaks them) is fixed and given its state
//!   anew; so is a replica made anew (culled and back, respawned).

use std::collections::HashSet;

use vimp_proto::{VehicleDetail, detail, vehicle_flags};

use crate::game::{GameRef, valid};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VehicleConfig {
    /// Send and show vehicles' details and switches (`vehicle_details` in vimp.ini).
    pub enabled: bool,
    /// How often an owned vehicle's detail is read and sent (ms).
    pub interval_ms: u64,
    /// Most details read in one frame (the rest wait for the next).
    pub per_frame: u32,
}

impl Default for VehicleConfig {
    fn default() -> Self {
        Self { enabled: true, interval_ms: 500, per_frame: 4 }
    }
}

/// One change to make on a replica vehicle.
#[derive(Debug, Clone, PartialEq)]
pub enum VehicleOp {
    /// A [`vehicle_flags`] switch on or off.
    Switch { flag: u16, on: bool },
    /// Everything whole again (then the detail is applied anew).
    Repair,
    Colours([u16; 4]),
    Mod { slot: u8, index: i16 },
    Plate(String),
    Livery(i16),
    Lock(u8),
    BreakWindow(u8),
    BreakDoor(u8),
    OpenDoor(u8),
    ShutDoor(u8),
    BurstTyre(u8),
    FixTyre(u8),
    BodyHealth(f32),
    EngineHealth(f32),
    PetrolHealth(f32),
    /// GTA VI: wear `recipe` in look `category` (0: nothing there).
    Look { category: u32, recipe: u32 },
    /// GTA VI: exactly these items fitted (sorted): the missing ones added, the others taken off.
    Fitted(Vec<u32>),
}

/// A health counts as changed past 1% of its size (at least 0.01): the owner's car losing a
/// sliver of paint is not a call every half second.
fn moved(a: f32, b: f32) -> bool {
    (a - b).abs() > 0.01 * a.abs().max(b.abs()).max(1.0)
}

fn bits(mask: u8) -> impl Iterator<Item = u8> {
    (0..8u8).filter(move |i| mask & (1 << i) != 0)
}

/// Everything `d` carries, onto a vehicle as the game made it (stock, whole, shut).
fn full_ops(d: &VehicleDetail) -> Vec<VehicleOp> {
    let mut ops = Vec::new();
    if d.carries(detail::COLOURS) {
        ops.push(VehicleOp::Colours(d.colours));
    }
    if d.carries(detail::MODS) {
        ops.extend(d.mods.iter().map(|&(slot, index)| VehicleOp::Mod { slot, index }));
    }
    if d.carries(detail::PLATE) {
        ops.push(VehicleOp::Plate(d.plate.clone()));
    }
    if d.carries(detail::LIVERY) {
        ops.push(VehicleOp::Livery(d.livery));
    }
    if d.carries(detail::LOCK) {
        ops.push(VehicleOp::Lock(d.lock));
    }
    if d.carries(detail::DAMAGE) {
        ops.extend(bits(d.windows_broken).map(VehicleOp::BreakWindow));
        ops.extend(bits(d.doors_broken).map(VehicleOp::BreakDoor));
        ops.extend(bits(d.doors_open & !d.doors_broken).map(VehicleOp::OpenDoor));
        ops.extend(bits(d.tyres_burst).map(VehicleOp::BurstTyre));
    }
    if d.carries(detail::BODY_HEALTH) {
        ops.push(VehicleOp::BodyHealth(d.body_health));
    }
    if d.carries(detail::ENGINE_HEALTH) {
        ops.push(VehicleOp::EngineHealth(d.engine_health));
    }
    if d.carries(detail::PETROL_HEALTH) {
        ops.push(VehicleOp::PetrolHealth(d.petrol_health));
    }
    if d.carries(detail::LOOKS) {
        ops.extend(d.looks.iter().map(|&(category, recipe)| VehicleOp::Look { category, recipe }));
    }
    if d.carries(detail::FITTED) {
        ops.push(VehicleOp::Fitted(d.fitted.clone()));
    }
    ops
}

/// What turns `last` (as applied) into `new`, and what is applied afterwards. Fields `new` does
/// not carry are left as they are; fields `last` never had are applied in full.
pub fn detail_ops(last: Option<&VehicleDetail>, new: &VehicleDetail) -> (Vec<VehicleOp>, VehicleDetail) {
    let Some(last) = last else {
        return (full_ops(new), new.clone());
    };
    let mut merged = last.merged(new);
    let had = |bit: u16| last.carries(bit) && new.carries(bit);
    // Windows or doors whole again: only a repair does that.
    if had(detail::DAMAGE) && (last.windows_broken & !new.windows_broken != 0 || last.doors_broken & !new.doors_broken != 0) {
        let mut ops = vec![VehicleOp::Repair];
        ops.extend(full_ops(&merged));
        return (ops, merged);
    }
    let mut ops = Vec::new();
    if new.carries(detail::COLOURS) && (!had(detail::COLOURS) || last.colours != new.colours) {
        ops.push(VehicleOp::Colours(new.colours));
    }
    if new.carries(detail::MODS) {
        let before = |slot: u8| if had(detail::MODS) { last.mods.iter().find(|m| m.0 == slot).map(|m| m.1) } else { None };
        for &(slot, index) in &new.mods {
            if before(slot) != Some(index) {
                ops.push(VehicleOp::Mod { slot, index });
            }
        }
        if had(detail::MODS) {
            for &(slot, _) in &last.mods {
                if !new.mods.iter().any(|m| m.0 == slot) {
                    ops.push(VehicleOp::Mod { slot, index: -1 });
                }
            }
        }
    }
    if new.carries(detail::PLATE) && (!had(detail::PLATE) || last.plate != new.plate) {
        ops.push(VehicleOp::Plate(new.plate.clone()));
    }
    if new.carries(detail::LIVERY) && (!had(detail::LIVERY) || last.livery != new.livery) {
        ops.push(VehicleOp::Livery(new.livery));
    }
    if new.carries(detail::LOCK) && (!had(detail::LOCK) || last.lock != new.lock) {
        ops.push(VehicleOp::Lock(new.lock));
    }
    if new.carries(detail::DAMAGE) {
        let (wb, db, op, tb) = if had(detail::DAMAGE) { (last.windows_broken, last.doors_broken, last.doors_open, last.tyres_burst) } else { (0, 0, 0, 0) };
        ops.extend(bits(new.windows_broken & !wb).map(VehicleOp::BreakWindow));
        ops.extend(bits(new.doors_broken & !db).map(VehicleOp::BreakDoor));
        let open = new.doors_open & !new.doors_broken;
        let was_open = op & !db;
        ops.extend(bits(open & !was_open).map(VehicleOp::OpenDoor));
        ops.extend(bits(was_open & !open & !new.doors_broken).map(VehicleOp::ShutDoor));
        ops.extend(bits(new.tyres_burst & !tb).map(VehicleOp::BurstTyre));
        ops.extend(bits(tb & !new.tyres_burst).map(VehicleOp::FixTyre));
    }
    // Looks: a category the owner could not read this time keeps what it had.
    if new.carries(detail::LOOKS) {
        let before = |c: u32| if had(detail::LOOKS) { last.looks.iter().find(|l| l.0 == c).map(|l| l.1) } else { None };
        for &(category, recipe) in &new.looks {
            if before(category) != Some(recipe) {
                ops.push(VehicleOp::Look { category, recipe });
            }
        }
        if had(detail::LOOKS) {
            for &l in &last.looks {
                if !new.looks.iter().any(|n| n.0 == l.0) {
                    merged.looks.push(l);
                }
            }
            merged.looks.sort_by_key(|l| l.0);
        }
    }
    if new.carries(detail::FITTED) && (!had(detail::FITTED) || last.fitted != new.fitted) {
        ops.push(VehicleOp::Fitted(new.fitted.clone()));
    }
    // Healths: applied (and remembered) only when they moved enough.
    for (bit, before, now, op, slot) in [
        (detail::BODY_HEALTH, last.body_health, new.body_health, VehicleOp::BodyHealth as fn(f32) -> VehicleOp, 0),
        (detail::ENGINE_HEALTH, last.engine_health, new.engine_health, VehicleOp::EngineHealth, 1),
        (detail::PETROL_HEALTH, last.petrol_health, new.petrol_health, VehicleOp::PetrolHealth, 2),
    ] {
        if !new.carries(bit) {
            continue;
        }
        if !had(bit) || moved(before, now) {
            ops.push(op(now));
        } else {
            let keep = [&mut merged.body_health, &mut merged.engine_health, &mut merged.petrol_health];
            *keep[slot] = before;
        }
    }
    (ops, merged)
}

/// The switch changes from `last` (flags, known) to (`flags`, `known`): only switches the owner
/// could read, and only those that changed or were never applied.
pub fn switch_ops(last: (u16, u16), flags: u16, known: u16) -> Vec<VehicleOp> {
    vehicle_flags::ALL
        .iter()
        .filter(|&&f| known & f != 0)
        .filter(|&&f| last.1 & f == 0 || (last.0 ^ flags) & f != 0)
        .map(|&f| VehicleOp::Switch { flag: f, on: flags & f != 0 })
        .collect()
}

/// A vehicle this game has near a point: a candidate to stand for another player's car.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NearVehicle {
    pub entity: GameRef,
    pub model: u64,
    pub pos: [f32; 3],
    /// Someone sits at the wheel here (a ped of this game, or the local player).
    pub driven: bool,
}

/// A car of the same model this near (m) where another player's car was networked, or where it is
/// now, is taken to be the same car: a parked car both games have, or the protagonist's own.
pub const TWIN_RADIUS: f32 = 5.0;

/// The car this game already shows for another player's car of `model`, if any: the nearest of
/// `near` of that model within `radius` m of any of `at`, nobody at its wheel, not `taken` (vimp's
/// own replicas, the local player's car). Without one, a replica is made.
pub fn pick_twin(model: u64, at: &[[f32; 3]], near: &[NearVehicle], taken: &HashSet<GameRef>, radius: f32) -> Option<GameRef> {
    if model == 0 {
        return None;
    }
    let d = |p: [f32; 3]| at.iter().map(|a| ((p[0] - a[0]).powi(2) + (p[1] - a[1]).powi(2) + (p[2] - a[2]).powi(2)).sqrt()).fold(f32::MAX, f32::min);
    near.iter()
        .filter(|v| v.model == model && !v.driven && valid(v.entity) && !taken.contains(&v.entity))
        .map(|v| (v.entity, d(v.pos)))
        .filter(|(_, dd)| *dd <= radius)
        .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(e, _)| e)
}

/// A car of this game standing where another player's car is to be made, of another model, is
/// removed first when it is this near (m) and nobody is at its wheel: else the copy is made inside
/// it (ReVIved-MP's A95, DerpyLeader: a copy made inside a parked car stood 1 m up and knocked a
/// bumper off the car beside it).
pub const BLOCKER_RADIUS: f32 = 3.0;

/// The cars of `near` to remove before a copy is made at `at`: within `radius`, nobody at the
/// wheel, not `keep` (vimp's own replicas and shared cars, the cars the local player used).
pub fn pick_blockers(at: [f32; 3], near: &[NearVehicle], keep: &HashSet<GameRef>, radius: f32) -> Vec<GameRef> {
    near.iter()
        .filter(|v| !v.driven && valid(v.entity) && !keep.contains(&v.entity))
        .filter(|v| ((v.pos[0] - at[0]).powi(2) + (v.pos[1] - at[1]).powi(2) + (v.pos[2] - at[2]).powi(2)).sqrt() <= radius)
        .map(|v| v.entity)
        .collect()
}

/// A replica vehicle's side: the newest detail from its owner and what its replica shows.
#[derive(Debug, Clone, Default)]
pub struct RemoteVehicle {
    want: Option<VehicleDetail>,
    applied: Option<VehicleDetail>,
    /// Switches applied (flags, known).
    switches: (u16, u16),
}

impl RemoteVehicle {
    /// A detail from the owner (kept until the replica exists).
    pub fn set_detail(&mut self, d: VehicleDetail) {
        self.want = Some(match self.want.take() {
            Some(w) => w.merged(&d),
            None => d,
        });
    }

    pub fn detail(&self) -> Option<&VehicleDetail> {
        self.want.as_ref()
    }

    /// The replica is new (or gone): everything is applied again.
    pub fn forget_replica(&mut self) {
        self.applied = None;
        self.switches = (0, 0);
    }

    /// Its owner changed: what the earlier owner said is dropped, so the next owner's first detail
    /// is applied whole and nothing older shows until then.
    pub fn new_owner(&mut self) {
        self.want = None;
        self.forget_replica();
    }

    /// The changes to make now; they count as made.
    pub fn take_ops(&mut self, flags: u16, known: u16) -> Vec<VehicleOp> {
        let mut ops = switch_ops(self.switches, flags, known);
        // Switches not read this time keep what was applied.
        let (was, had) = self.switches;
        self.switches = ((was & !known) | (flags & known), had | known);
        if let Some(want) = &self.want
            && self.applied.as_ref() != Some(want)
        {
            let (more, now) = detail_ops(self.applied.as_ref(), want);
            ops.extend(more);
            self.applied = Some(now);
        }
        ops
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use VehicleOp::*;

    fn near(id: u64, model: u64, pos: [f32; 3], driven: bool) -> NearVehicle {
        NearVehicle { entity: [id, 1], model, pos, driven }
    }

    #[test]
    fn the_twin_is_the_nearest_empty_car_of_the_model() {
        let at = [[100.0, 200.0, 30.0]];
        let none = HashSet::new();
        let cars = [
            near(1, 7, [103.0, 200.0, 30.0], false),
            near(2, 7, [101.0, 200.0, 30.0], false),
            // Nearer, but another model or driven.
            near(3, 8, [100.0, 200.0, 30.0], false),
            near(4, 7, [100.5, 200.0, 30.0], true),
        ];
        assert_eq!(pick_twin(7, &at, &cars, &none, TWIN_RADIUS), Some([2, 1]));
        // One of vimp's own (a replica, the player's car) is never taken.
        let taken: HashSet<GameRef> = [[2, 1]].into_iter().collect();
        assert_eq!(pick_twin(7, &at, &cars, &taken, TWIN_RADIUS), Some([1, 1]));
        // Too far, or no model known: a replica is made.
        assert_eq!(pick_twin(7, &at, &[near(1, 7, [106.0, 200.0, 30.0], false)], &none, TWIN_RADIUS), None);
        assert_eq!(pick_twin(0, &at, &[near(1, 0, [100.0, 200.0, 30.0], false)], &none, TWIN_RADIUS), None);
        assert_eq!(pick_twin(7, &at, &[near(0, 7, [100.0, 200.0, 30.0], false)].map(|mut v| { v.entity = [0, 0]; v }), &none, TWIN_RADIUS), None);
        assert_eq!(pick_twin(7, &at, &[], &none, TWIN_RADIUS), None);
    }

    #[test]
    fn the_twin_may_be_where_the_car_was_networked_or_where_it_is() {
        // Networked at (0, 0); its driver has since gone 40 m: the parked twin here is still at (0, 0).
        let at = [[0.0, 0.0, 0.0], [40.0, 0.0, 0.0]];
        let cars = [near(1, 7, [1.0, 1.0, 0.0], false), near(2, 7, [80.0, 0.0, 0.0], false)];
        assert_eq!(pick_twin(7, &at, &cars, &HashSet::new(), TWIN_RADIUS), Some([1, 1]));
        assert_eq!(pick_twin(7, &at[1..], &cars, &HashSet::new(), TWIN_RADIUS), None);
    }

    #[test]
    fn a_new_owner_drops_the_old_owners_detail() {
        let mut v = RemoteVehicle::default();
        v.set_detail(VehicleDetail { has: detail::LOCK, lock: 2, ..Default::default() });
        assert!(!v.take_ops(0, 0).is_empty(), "the first owner's lock is applied");
        v.new_owner();
        assert!(v.detail().is_none(), "nothing of the old owner is kept");
        assert!(v.take_ops(0, 0).is_empty(), "and nothing is applied until the new owner speaks");
        v.set_detail(VehicleDetail { has: detail::LOCK, lock: 1, ..Default::default() });
        assert!(!v.take_ops(0, 0).is_empty(), "the new owner's detail is applied whole");
    }

    fn d() -> VehicleDetail {
        VehicleDetail {
            has: detail::LOCK | detail::DAMAGE | detail::BODY_HEALTH | detail::ENGINE_HEALTH,
            lock: 1,
            body_health: 1.0,
            engine_health: 1.0,
            ..Default::default()
        }
    }

    #[test]
    fn first_apply_sets_only_what_differs_from_a_new_car() {
        let mut x = d();
        x.windows_broken = 0b10;
        x.doors_open = 0b1001;
        x.doors_broken = 0b1000;
        let (ops, _) = detail_ops(None, &x);
        assert_eq!(ops, vec![Lock(1), BreakWindow(1), BreakDoor(3), OpenDoor(0), BodyHealth(1.0), EngineHealth(1.0)]);
    }

    #[test]
    fn nothing_changes_nothing_is_called() {
        let mut v = RemoteVehicle::default();
        v.set_detail(d());
        assert!(!v.take_ops(0, 0).is_empty());
        for _ in 0..5 {
            v.set_detail(d());
            assert_eq!(v.take_ops(0, 0), vec![], "the same detail again");
        }
        // A sliver of health is not a change; a real loss is, once.
        let mut x = d();
        x.body_health = 0.995;
        v.set_detail(x.clone());
        assert_eq!(v.take_ops(0, 0), vec![]);
        x.body_health = 0.6;
        v.set_detail(x.clone());
        assert_eq!(v.take_ops(0, 0), vec![BodyHealth(0.6)]);
        assert_eq!(v.take_ops(0, 0), vec![]);
    }

    #[test]
    fn changes_are_applied_once_each() {
        let mut v = RemoteVehicle::default();
        v.set_detail(d());
        v.take_ops(0, 0);
        let mut x = d();
        x.lock = 2;
        x.doors_open = 0b1;
        x.tyres_burst = 0b10_0000;
        v.set_detail(x.clone());
        assert_eq!(v.take_ops(0, 0), vec![Lock(2), OpenDoor(0), BurstTyre(5)]);
        x.doors_open = 0;
        x.tyres_burst = 0;
        v.set_detail(x.clone());
        assert_eq!(v.take_ops(0, 0), vec![ShutDoor(0), FixTyre(5)]);
        // A door opened then broken off: broken, not opened or shut.
        x.doors_open = 0b100;
        x.doors_broken = 0b100;
        v.set_detail(x);
        assert_eq!(v.take_ops(0, 0), vec![BreakDoor(2)]);
    }

    #[test]
    fn a_repair_fixes_and_reapplies() {
        let mut v = RemoteVehicle::default();
        let mut x = d();
        x.windows_broken = 0b11;
        x.engine_health = 0.2;
        v.set_detail(x.clone());
        v.take_ops(0, 0);
        x.windows_broken = 0;
        x.engine_health = 1.0;
        v.set_detail(x);
        assert_eq!(v.take_ops(0, 0), vec![Repair, Lock(1), BodyHealth(1.0), EngineHealth(1.0)]);
    }

    #[test]
    fn fields_a_sample_lacks_are_left_alone() {
        let mut v = RemoteVehicle::default();
        v.set_detail(d());
        v.take_ops(0, 0);
        // The owner could not read the lock this time: not unlocked.
        v.set_detail(VehicleDetail { has: detail::ENGINE_HEALTH, engine_health: 0.5, ..Default::default() });
        assert_eq!(v.take_ops(0, 0), vec![EngineHealth(0.5)]);
        // Colours and a mod arrive later; then one mod back to stock.
        let c = VehicleDetail { has: detail::COLOURS | detail::MODS | detail::PLATE | detail::LIVERY, colours: [1, 2, 3, 4], mods: vec![(0, 1), (4, 2)], plate: "AB 12".into(), livery: 2, ..Default::default() };
        v.set_detail(c.clone());
        assert_eq!(v.take_ops(0, 0), vec![Colours([1, 2, 3, 4]), Mod { slot: 0, index: 1 }, Mod { slot: 4, index: 2 }, Plate("AB 12".into()), Livery(2)]);
        v.set_detail(VehicleDetail { mods: vec![(4, 2)], ..c });
        assert_eq!(v.take_ops(0, 0), vec![Mod { slot: 0, index: -1 }]);
    }

    #[test]
    fn a_new_replica_gets_everything_again() {
        let mut v = RemoteVehicle::default();
        let mut x = d();
        x.tyres_burst = 1;
        v.set_detail(x);
        let first = v.take_ops(vehicle_flags::LIGHTS, vehicle_flags::LIGHTS | vehicle_flags::SIREN);
        assert_eq!(v.take_ops(vehicle_flags::LIGHTS, vehicle_flags::LIGHTS | vehicle_flags::SIREN), vec![]);
        v.forget_replica();
        assert_eq!(v.take_ops(vehicle_flags::LIGHTS, vehicle_flags::LIGHTS | vehicle_flags::SIREN), first);
    }

    #[test]
    fn switches_apply_on_change_and_only_when_known() {
        use vehicle_flags::*;
        let mut v = RemoteVehicle::default();
        assert_eq!(v.take_ops(0, 0), vec![], "nothing known: nothing done");
        assert_eq!(v.take_ops(ENGINE | SIREN, ENGINE), vec![Switch { flag: ENGINE, on: true }], "the siren is not known");
        assert_eq!(v.take_ops(ENGINE, ENGINE), vec![]);
        assert_eq!(v.take_ops(ENGINE | LIGHTS, ENGINE | LIGHTS), vec![Switch { flag: LIGHTS, on: true }]);
        assert_eq!(v.take_ops(LIGHTS, ENGINE | LIGHTS), vec![Switch { flag: ENGINE, on: false }]);
        // A sample that could not read the lights leaves them on.
        assert_eq!(v.take_ops(0, ENGINE), vec![]);
        assert_eq!(v.take_ops(LIGHTS, ENGINE | LIGHTS), vec![]);
        assert_eq!(v.take_ops(0, ENGINE | LIGHTS), vec![Switch { flag: LIGHTS, on: false }]);
    }

    #[test]
    fn looks_apply_per_category_on_change() {
        let mut v = RemoteVehicle::default();
        let looks = |l: &[(u32, u32)]| VehicleDetail { has: detail::LOOKS, looks: l.to_vec(), ..Default::default() };
        v.set_detail(looks(&[(1, 10), (2, 0)]));
        assert_eq!(v.take_ops(0, 0), vec![Look { category: 1, recipe: 10 }, Look { category: 2, recipe: 0 }], "all, on a new replica");
        v.set_detail(looks(&[(1, 10), (2, 0)]));
        assert_eq!(v.take_ops(0, 0), vec![]);
        v.set_detail(looks(&[(1, 11), (2, 0)]));
        assert_eq!(v.take_ops(0, 0), vec![Look { category: 1, recipe: 11 }], "only the category that changed");
        // A category the owner could not read this time is left as it is, and not re-applied later.
        v.set_detail(looks(&[(2, 0)]));
        assert_eq!(v.take_ops(0, 0), vec![]);
        v.set_detail(looks(&[(1, 11), (2, 0)]));
        assert_eq!(v.take_ops(0, 0), vec![]);
    }

    #[test]
    fn fitted_items_go_as_one_list_when_they_change() {
        let mut v = RemoteVehicle::default();
        let fitted = |l: &[u32]| VehicleDetail { has: detail::FITTED, fitted: l.to_vec(), ..Default::default() };
        v.set_detail(fitted(&[1, 2, 3]));
        assert_eq!(v.take_ops(0, 0), vec![Fitted(vec![1, 2, 3])], "all, on a new replica");
        v.set_detail(fitted(&[1, 2, 3]));
        assert_eq!(v.take_ops(0, 0), vec![]);
        v.set_detail(fitted(&[1, 4]));
        assert_eq!(v.take_ops(0, 0), vec![Fitted(vec![1, 4])]);
        // A sample without the list (unreadable this time) leaves the car as it is.
        v.set_detail(VehicleDetail { has: detail::LOCK, lock: 1, ..Default::default() });
        assert_eq!(v.take_ops(0, 0), vec![Lock(1)]);
        v.set_detail(fitted(&[1, 4]));
        assert_eq!(v.take_ops(0, 0), vec![]);
    }

    #[test]
    fn a_parked_car_of_another_model_on_the_spot_is_cleared() {
        let at = [100.0, 200.0, 30.0];
        let car = |n: u64, model: u64, pos: [f32; 3], driven: bool| NearVehicle { entity: [n, 1], model, pos, driven };
        let near = [
            car(1, 8, [101.0, 200.0, 30.0], false),
            car(2, 9, [100.0, 202.0, 30.0], true),
            car(3, 8, [104.0, 200.0, 30.0], false),
            car(4, 8, [100.0, 199.0, 30.0], false),
        ];
        let keep: HashSet<GameRef> = [[4, 1]].into_iter().collect();
        assert_eq!(pick_blockers(at, &near, &keep, BLOCKER_RADIUS), vec![[1, 1]], "not driven, not kept, within 3 m");
        assert!(pick_blockers(at, &[], &keep, BLOCKER_RADIUS).is_empty());
    }
}
