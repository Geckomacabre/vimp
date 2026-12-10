//! An in-memory game for tests and headless clients: entities are records, spawns finish a
//! couple of ticks later (as GTA VI's script tasks do), natives answer from a small table.

use std::collections::{BTreeMap, HashMap};

use vimp_proto::{EntityKind, EntityState, PlayerState, VehicleDetail, detail};

use crate::game::{Game, GameRef, LocalPlayer, LocalVehicle, SpawnStatus, Ticket};
use crate::vehicle::{NearVehicle, VehicleOp};

#[derive(Debug, Clone, PartialEq)]
pub struct StubEntity {
    pub kind: EntityKind,
    pub model: u64,
    pub pos: [f32; 3],
    pub heading: f32,
    pub rot: [f32; 3],
    pub vel: [f32; 3],
    pub vehicle: Option<(GameRef, i8)>,
    pub snaps: u32,
    pub drives: u32,
    /// Tasks mode: the last walk task (goal, move blend), tasks given, jumps.
    pub task: Option<([f32; 3], f32)>,
    pub tasks: u32,
    pub jumps: u32,
    /// Climbs (`ped_climb`) and ducks (`ped_crouch(true)`) it was told.
    pub climbs: u32,
    pub ducks: u32,
    /// Stance: knocked down (`ped_down`), how often, and crouched (`ped_crouch`).
    pub down: bool,
    pub downs: u32,
    pub crouched: bool,
    /// Vehicle smoothing: velocity/rotation steers.
    pub steers: u32,
    /// Combat: health (dead at 0 or less), who last hurt it, the weapon in hand, shots replayed
    /// (from, to, weapon), damage applied by the network (amount, attacker, weapon), aim.
    pub health: i32,
    pub damager: Option<GameRef>,
    pub weapon: u32,
    pub shots: Vec<([f32; 3], [f32; 3], u32)>,
    pub damage_taken: Vec<(i32, GameRef, u32)>,
    pub aiming_at: Option<[f32; 3]>,
    /// The gadget use last applied (`ped_gadget`): flashlight lit, item-interaction state, and
    /// how many times it was said.
    pub gadget: (bool, u32),
    pub gadget_calls: u32,
    /// Population: made by the game itself (ambient), not by a script or vimp.
    pub ambient: bool,
    /// Vehicles: the last steering bias given, and whether the engine was started.
    pub steer: Option<f32>,
    pub engine: bool,
    /// Vehicles: the steering (-1 .. 1) and pedals (throttle, brake, handbrake) the game holds:
    /// None unreadable; set by `set_steering` / `set_pedals` and by a test or the ghost.
    pub steering: Option<f32>,
    pub pedals: Option<[f32; 3]>,
    /// Appearance: what it wears (keys), and looks applied to it.
    pub look: Vec<u64>,
    pub looks_applied: u32,
    /// Vehicles: their switches (flags, known: what this game "can read" of them), their detail
    /// (None: not readable), and the changes vimp made to it.
    pub switches: (u16, u16),
    pub detail: Option<VehicleDetail>,
    pub vehicle_ops: Vec<VehicleOp>,
    /// Weapons it carries (`carried_weapons`; given by `stow_weapons`), and where it points
    /// (`ped_point`) and how often it started.
    pub carried: Vec<u32>,
    pub pointing: Option<[f32; 3]>,
    pub points: u32,
    /// Police sync: police or not, rounds for its weapon, its combat target (set by a test or
    /// `task_combat`), combat tasks given, and bullets with damage fired (to, damage).
    pub police: bool,
    pub ammo: Option<i32>,
    pub combat_target: Option<GameRef>,
    pub combat_tasks: u32,
    pub bullets: Vec<([f32; 3], i32)>,
    /// NPC outfits: the asset it was dressed from (set by a test: what `npc_outfit` reads), and
    /// those it was dressed from by `dress_npc`.
    pub outfit: Option<[u32; 3]>,
    pub dressed_from: Vec<[u32; 3]>,
}

#[derive(Debug, Default)]
pub struct StubGame {
    pub entities: BTreeMap<GameRef, StubEntity>,
    next: u64,
    tickets: HashMap<Ticket, (u32, Option<GameRef>, EntityKind, u64, [f32; 3], f32)>,
    next_ticket: Ticket,
    /// Ticks a spawn takes.
    pub spawn_ticks: u32,
    pub fail_models: Vec<u64>,
    /// Another plugin's menu (or the pause menu) is open (`other_menu_open`).
    pub other_menu: bool,
    /// Where the gameplay camera looks (`point_target`).
    pub camera_target: Option<[f32; 3]>,
    pub player: Option<GameRef>,
    pub local: PlayerState,
    pub local_vehicle: Option<GameRef>,
    /// The local player's seat in `local_vehicle` (-1 the driver's, the default).
    pub local_seat: Option<i8>,
    /// Passenger seats a vehicle has (`free_seat`; 3 if not set).
    pub passenger_seats: HashMap<GameRef, i8>,
    pub menu: Option<String>,
    pub hud: Option<String>,
    pub holding: bool,
    pub logs: Vec<String>,
    /// Natives called: (hash, args).
    pub calls: Vec<(u64, Vec<u64>)>,
    /// Canned native answers by hash.
    pub answers: HashMap<u64, [u64; 4]>,
    pub teleports: Vec<([f32; 3], f32)>,
    /// Frames the population was suppressed.
    pub suppressed: u32,
    /// The game lists its entities (`ambient_near`), as Larp's `world_get_all`.
    pub lists: bool,
    /// Peds get in and out of vehicles by task (`ped_enter` / `ped_leave`); the tasks given (the
    /// ped, the vehicle and seat getting in, None getting out). The test finishes them.
    pub board_tasks: bool,
    /// The ground at the local player is not loaded yet (`ground_loaded` says no).
    pub ground_missing: bool,
    /// The local player is held in place (`hold_local`).
    pub held: bool,
    /// Peds told to run from a copy (`scare_peds`): (copy, ped).
    pub scared: Vec<(GameRef, GameRef)>,
    /// The local player is getting into this vehicle's seat (`entering`), until seated or stopped.
    pub local_entering: Option<(GameRef, i8)>,
    /// The game keeps saying the local player goes for the seat in `local_entering` whatever is
    /// done (stopped, tasked or seated), as a host's game did with the jack guard's first version.
    pub stubborn_entering: bool,
    pub boardings: Vec<(GameRef, Option<(GameRef, i8)>)>,
    /// `closest_ambient` searches made.
    pub probes: u32,
    /// Time and weather: the clock (None: unknown), whether it is stopped, the weather (previous,
    /// next, blend), whether the cycle is frozen, what was set, and how often it was given back.
    pub clock: Option<(u8, u8, u8)>,
    pub clock_paused: bool,
    pub clock_sets: Vec<(u8, u8, u8)>,
    pub weather_state: (u32, u32, f32),
    pub weather_frozen: bool,
    pub weather_sets: Vec<(u32, f32)>,
    pub world_released: u32,
    /// Vehicles of this game taken to stand for another player's (`adopt_vehicle`).
    pub adopted: Vec<GameRef>,
    /// Co-op: the local wanted level (None unreadable), times it was cleared, blips (entity or
    /// position) live, the mission status, the cutscene playing and skips, props this game says
    /// are the local player's, and the objects it lists.
    pub wanted: Option<u8>,
    pub wanted_clears: u32,
    pub blips: Vec<(GameRef, Option<GameRef>, Option<[f32; 3]>)>,
    next_blip: u64,
    pub mission: Option<(u32, u16, Option<[f32; 3]>)>,
    pub cutscene: Option<u32>,
    pub skips: u32,
    pub own_props: std::collections::HashSet<GameRef>,
    /// Vehicles made undamageable (`guard_replica`).
    pub guarded: std::collections::HashSet<GameRef>,
    /// Entities whose health the game will not set (a ped without its health part).
    pub no_set_health: std::collections::HashSet<GameRef>,
    /// References gone from the game that still read, as the game's do, as a dead entity at the
    /// origin.
    pub ghosts: std::collections::HashSet<GameRef>,
    /// The maximum wanted level (`set_max_wanted`; None: not readable).
    pub max_wanted: Option<u8>,
}

impl StubGame {
    pub fn new(model: u64, pos: [f32; 3]) -> Self {
        let mut g = Self { spawn_ticks: 2, clock: Some((12, 0, 0)), weather_state: (0x614A_1F91, 0x614A_1F91, 0.0), max_wanted: Some(5), ..Default::default() };
        let r = g.make(EntityKind::Ped, model, pos, 0.0);
        g.player = Some(r);
        g.local = PlayerState { pos, model, health: 200, ..Default::default() };
        g
    }

    pub fn make(&mut self, kind: EntityKind, model: u64, pos: [f32; 3], heading: f32) -> GameRef {
        self.next += 1;
        let r = [0x1000 + self.next, 0xABCD];
        self.entities.insert(r, StubEntity {
                kind,
                model,
                pos,
                heading,
                rot: [0.0, 0.0, heading],
                vel: [0.0; 3],
                vehicle: None,
                snaps: 0,
                drives: 0,
                task: None,
                tasks: 0,
                jumps: 0,
                climbs: 0,
                ducks: 0,
                down: false,
                downs: 0,
                crouched: false,
                steers: 0,
                health: 200,
                damager: None,
                weapon: 0,
                shots: Vec::new(),
                damage_taken: Vec::new(),
                aiming_at: None,
                gadget: (false, 0),
                gadget_calls: 0,
                ambient: false,
                steer: None,
                steering: None,
                pedals: None,
                engine: false,
                look: Vec::new(),
                looks_applied: 0,
                switches: (0, 0),
                detail: None,
                vehicle_ops: Vec::new(),
                carried: Vec::new(),
                pointing: None,
                points: 0,
                police: false,
                ammo: None,
                combat_target: None,
                combat_tasks: 0,
                bullets: Vec::new(),
                outfit: None,
                dressed_from: Vec::new(),
            },);
        r
    }

    /// Moves the local player (and its vehicle).
    pub fn walk(&mut self, pos: [f32; 3], heading: f32, vel: [f32; 3]) {
        self.local.pos = pos;
        self.local.heading = heading;
        self.local.vel = vel;
        self.local.speed = (vel[0] * vel[0] + vel[1] * vel[1] + vel[2] * vel[2]).sqrt();
        if let Some(p) = self.player.and_then(|p| self.entities.get_mut(&p)) {
            p.pos = pos;
        }
        if let Some(v) = self.local_vehicle.and_then(|v| self.entities.get_mut(&v)) {
            v.pos = pos;
            v.rot[2] = heading;
            v.vel = vel;
        }
    }

    /// Ticks spawns along; call once per client tick.
    pub fn step(&mut self) {
        let mut done = Vec::new();
        for (t, s) in self.tickets.iter_mut() {
            if s.1.is_none() {
                if s.0 > 0 {
                    s.0 -= 1;
                }
                if s.0 == 0 {
                    done.push(*t);
                }
            }
        }
        for t in done {
            let (_, _, kind, model, pos, heading) = self.tickets[&t];
            if self.fail_models.contains(&model) {
                self.tickets.get_mut(&t).expect("listed").1 = Some([0, 0]);
                continue;
            }
            let r = self.make(kind, model, pos, heading);
            self.tickets.get_mut(&t).expect("listed").1 = Some(r);
        }
    }

    /// An ambient ped or vehicle, as the game's population makes them.
    pub fn make_ambient(&mut self, kind: EntityKind, model: u64, pos: [f32; 3]) -> GameRef {
        let r = self.make(kind, model, pos, 0.0);
        if let Some(e) = self.entities.get_mut(&r) {
            e.ambient = true;
        }
        r
    }

    /// Something in this game hurts `e` (a bullet from `by`).
    pub fn hurt(&mut self, e: GameRef, amount: i32, by: GameRef) {
        if let Some(x) = self.entities.get_mut(&e) {
            x.health -= amount;
            x.damager = Some(by);
        }
    }

    pub fn of_kind(&self, kind: EntityKind) -> Vec<(&GameRef, &StubEntity)> {
        self.entities.iter().filter(|(r, e)| e.kind == kind && Some(**r) != self.player).collect()
    }
}

impl Game for StubGame {
    fn local_player(&mut self) -> Option<LocalPlayer> {
        let ped = self.player?;
        let seat = self.local_seat.unwrap_or(-1);
        let vehicle = self.local_vehicle.and_then(|v| self.entities.get(&v).map(|e| LocalVehicle { entity: v, model: e.model, seat }));
        Some(LocalPlayer { ped, state: self.local, vehicle })
    }
    fn spawn(&mut self, kind: EntityKind, model: u64, pos: [f32; 3], heading: f32) -> Ticket {
        self.next_ticket += 1;
        self.tickets.insert(self.next_ticket, (self.spawn_ticks, None, kind, model, pos, heading));
        self.next_ticket
    }
    fn spawn_status(&mut self, ticket: Ticket) -> SpawnStatus {
        match self.tickets.get(&ticket) {
            None => SpawnStatus::Failed("no such ticket".into()),
            Some((_, None, ..)) => SpawnStatus::Pending,
            Some((_, Some([0, 0]), ..)) => SpawnStatus::Failed("model refused".into()),
            Some((_, Some(r), ..)) => SpawnStatus::Done(*r),
        }
    }
    fn delete(&mut self, entity: GameRef) {
        self.entities.remove(&entity);
    }
    fn exists(&mut self, entity: GameRef) -> bool {
        self.entities.contains_key(&entity)
    }
    fn entity_pos(&mut self, entity: GameRef) -> Option<[f32; 3]> {
        self.entities.get(&entity).map(|e| e.pos)
    }
    fn entity_model(&mut self, entity: GameRef) -> u64 {
        self.entities.get(&entity).map_or(0, |e| e.model)
    }
    fn drive_ped(&mut self, ped: GameRef, target: &PlayerState, snap: bool) {
        if let Some(e) = self.entities.get_mut(&ped) {
            // The stub "walks" exactly to the target.
            e.pos = target.pos;
            e.heading = target.heading;
            e.vel = target.vel;
            if snap {
                e.snaps += 1;
            } else {
                e.drives += 1;
            }
        }
    }
    fn ped_go(&mut self, ped: GameRef, goal: [f32; 3], blend: f32, target: &PlayerState) {
        if let Some(e) = self.entities.get_mut(&ped) {
            // Perfect locomotion: the ped is where it should be, facing its way.
            e.pos = target.pos;
            e.heading = target.heading;
            e.task = Some((goal, blend));
            e.tasks += 1;
            e.drives += 1;
        }
    }
    fn ped_jump(&mut self, ped: GameRef) {
        if let Some(e) = self.entities.get_mut(&ped) {
            e.jumps += 1;
        }
    }
    fn ped_down(&mut self, ped: GameRef, down: bool) {
        if let Some(e) = self.entities.get_mut(&ped) {
            e.down = down;
            e.downs += u32::from(down);
        }
    }
    fn ped_climb(&mut self, ped: GameRef) {
        if let Some(e) = self.entities.get_mut(&ped) {
            e.climbs += 1;
        }
    }
    fn ped_crouch(&mut self, ped: GameRef, on: bool) {
        if let Some(e) = self.entities.get_mut(&ped) {
            e.crouched = on;
            e.ducks += u32::from(on);
        }
    }
    fn ped_face(&mut self, ped: GameRef, heading: f32) {
        if let Some(e) = self.entities.get_mut(&ped) {
            e.heading = heading;
            e.drives += 1;
        }
    }
    fn entity_rot(&mut self, entity: GameRef) -> Option<[f32; 3]> {
        self.entities.get(&entity).map(|e| e.rot)
    }
    fn steer_entity(&mut self, entity: GameRef, vel: [f32; 3], rot: [f32; 3], target: &EntityState) {
        if let Some(e) = self.entities.get_mut(&entity) {
            // Perfect physics: on track, with the velocity and rotation given.
            e.pos = target.pos;
            e.vel = vel;
            e.rot = rot;
            e.steers += 1;
            e.drives += 1;
        }
    }
    fn seat_ped(&mut self, ped: GameRef, vehicle: Option<GameRef>, seat: i8) {
        if let Some(e) = self.entities.get_mut(&ped) {
            e.vehicle = vehicle.map(|v| (v, seat));
        }
        if Some(ped) == self.player {
            self.local_vehicle = vehicle;
            self.local_seat = vehicle.map(|_| seat);
            if !self.stubborn_entering {
                self.local_entering = None;
            }
        }
    }
    fn entity_state(&mut self, entity: GameRef) -> Option<EntityState> {
        if self.ghosts.contains(&entity) && !self.entities.contains_key(&entity) {
            return Some(EntityState { flags: vimp_proto::entity_flags::DEAD, ..Default::default() });
        }
        self.entities.get(&entity).map(|e| EntityState {
            time_ms: 0,
            pos: e.pos,
            rot: e.rot,
            vel: e.vel,
            health: e.health.clamp(0, 65535) as u16,
            flags: if e.health <= 0 {
                vimp_proto::entity_flags::DEAD
            } else if e.down && e.kind == EntityKind::Ped {
                vimp_proto::entity_flags::DOWN
            } else {
                0
            },
            vehicle: 0,
            seat: 0,
            ang_vel: [0.0; 3],
            vehicle_flags: 0,
            vehicle_known: 0,
            steer: 0,
            throttle: 0,
            brake: 0,
            handbrake: false,
        })
    }
    fn drive_entity(&mut self, entity: GameRef, target: &EntityState, snap: bool) {
        if let Some(e) = self.entities.get_mut(&entity) {
            e.pos = target.pos;
            e.rot = target.rot;
            e.vel = target.vel;
            if snap {
                e.snaps += 1;
            } else {
                e.drives += 1;
            }
        }
    }
    fn health(&mut self, entity: GameRef) -> Option<i32> {
        self.entities.get(&entity).map(|e| e.health)
    }
    fn set_health(&mut self, entity: GameRef, health: i32, _killer: GameRef) {
        if self.no_set_health.contains(&entity) {
            return;
        }
        if let Some(e) = self.entities.get_mut(&entity) {
            e.health = health;
        }
    }
    fn is_dead(&mut self, entity: GameRef) -> bool {
        self.entities.get(&entity).is_some_and(|e| e.health <= 0)
    }
    fn damaged_by(&mut self, victim: GameRef, attacker: GameRef) -> bool {
        self.entities.get(&victim).is_some_and(|e| e.damager == Some(attacker))
    }
    fn clear_damage(&mut self, victim: GameRef) {
        if let Some(e) = self.entities.get_mut(&victim) {
            e.damager = None;
        }
    }
    fn apply_damage(&mut self, entity: GameRef, _kind: EntityKind, amount: i32, attacker: GameRef, weapon: u32) {
        if let Some(e) = self.entities.get_mut(&entity) {
            e.health -= amount;
            e.damage_taken.push((amount, attacker, weapon));
        }
        if Some(entity) == self.player {
            self.local.health = self.local.health.saturating_sub(amount.clamp(0, 65535) as u16);
            if self.local.health == 0 {
                self.local.flags |= vimp_proto::flags::DEAD;
            }
        }
    }
    fn ped_weapon(&mut self, ped: GameRef, weapon: u32) {
        if let Some(e) = self.entities.get_mut(&ped) {
            e.weapon = weapon;
        }
    }
    fn ped_gadget(&mut self, ped: GameRef, _weapon: u32, light: bool, item_state: u32) {
        if let Some(e) = self.entities.get_mut(&ped) {
            e.gadget = (light, item_state);
            e.gadget_calls += 1;
        }
    }
    fn carried_weapons(&mut self, ped: GameRef) -> Option<Vec<u32>> {
        self.entities.get(&ped).map(|e| e.carried.clone())
    }
    fn stow_weapons(&mut self, ped: GameRef, weapons: &[u32]) -> crate::loadout::Stowed {
        let mut s = crate::loadout::Stowed::default();
        let Some(e) = self.entities.get_mut(&ped) else {
            s.failed = weapons.len();
            return s;
        };
        for &w in weapons {
            if e.carried.contains(&w) {
                s.had += 1;
            } else {
                e.carried.push(w);
                s.given += 1;
            }
        }
        s
    }
    fn ped_point(&mut self, ped: GameRef, at: Option<[f32; 3]>) {
        if let Some(e) = self.entities.get_mut(&ped) {
            e.points += u32::from(e.pointing.is_none() && at.is_some());
            e.pointing = at;
        }
    }
    fn point_target(&mut self) -> Option<[f32; 3]> {
        self.camera_target
    }
    fn other_menu_open(&mut self) -> bool {
        self.other_menu
    }
    fn fire_shot(&mut self, shooter: GameRef, from: [f32; 3], to: [f32; 3], weapon: u32) {
        if let Some(e) = self.entities.get_mut(&shooter) {
            e.shots.push((from, to, weapon));
        }
    }
    fn fire_bullet(&mut self, shooter: GameRef, from: [f32; 3], to: [f32; 3], weapon: u32, damage: i32) {
        self.fire_shot(shooter, from, to, weapon);
        if let Some(e) = self.entities.get_mut(&shooter) {
            e.bullets.push((to, damage));
        }
    }
    fn ped_combat(&mut self, ped: GameRef) -> Option<crate::police::PedCombat> {
        let e = self.entities.get(&ped)?;
        Some(crate::police::PedCombat { weapon: e.weapon, target: e.combat_target, police: e.police, ammo: e.ammo })
    }
    fn npc_outfit(&mut self, ped: GameRef) -> Option<[u32; 3]> {
        self.entities.get(&ped).and_then(|e| e.outfit)
    }
    fn dress_npc(&mut self, ped: GameRef, outfit: [u32; 3]) {
        if let Some(e) = self.entities.get_mut(&ped) {
            e.outfit = Some(outfit);
            e.dressed_from.push(outfit);
        }
    }
    fn task_combat(&mut self, ped: GameRef, target: GameRef) {
        if let Some(e) = self.entities.get_mut(&ped) {
            e.combat_target = Some(target);
            e.combat_tasks += 1;
        }
    }
    fn max_wanted(&mut self) -> Option<u8> {
        self.max_wanted
    }
    fn set_max_wanted(&mut self, level: u8) {
        self.max_wanted = Some(level);
    }
    fn ped_aim(&mut self, ped: GameRef, at: Option<[f32; 3]>, heading: f32) {
        if let Some(e) = self.entities.get_mut(&ped) {
            e.aiming_at = at;
            if at.is_some() {
                e.heading = heading;
            }
        }
    }
    fn closest_ambient(&mut self, kind: EntityKind, at: [f32; 3], radius: f32) -> Option<GameRef> {
        self.probes += 1;
        let d = |p: [f32; 3]| ((p[0] - at[0]).powi(2) + (p[1] - at[1]).powi(2) + (p[2] - at[2]).powi(2)).sqrt();
        self.entities
            .iter()
            .filter(|(_, e)| e.ambient && e.kind == kind && e.health > 0 && d(e.pos) <= radius)
            .min_by(|a, b| d(a.1.pos).partial_cmp(&d(b.1.pos)).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(r, _)| *r)
    }
    fn ambient_near(&mut self, kind: EntityKind, centres: &[[f32; 3]], radius: f32) -> Option<Vec<GameRef>> {
        if !self.lists {
            return None;
        }
        let near = |p: [f32; 3]| centres.iter().any(|c| ((p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2) + (p[2] - c[2]).powi(2)).sqrt() <= radius);
        Some(self.entities.iter().filter(|(_, e)| e.ambient && e.kind == kind && e.health > 0 && near(e.pos)).map(|(r, _)| *r).collect())
    }
    fn list_entities(&mut self, kind: EntityKind) -> Option<Vec<GameRef>> {
        if !self.lists {
            return None;
        }
        Some(self.entities.iter().filter(|(_, e)| e.kind == kind).map(|(r, _)| *r).collect())
    }
    fn is_ambient_near(&mut self, e: GameRef, _kind: EntityKind, centres: &[[f32; 3]], radius: f32) -> bool {
        let near = |p: [f32; 3]| centres.iter().any(|c| ((p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2) + (p[2] - c[2]).powi(2)).sqrt() <= radius);
        self.entities.get(&e).is_some_and(|x| x.ambient && x.health > 0 && near(x.pos))
    }
    fn steering(&mut self, vehicle: GameRef) -> Option<f32> {
        self.entities.get(&vehicle).and_then(|e| e.steering)
    }
    fn set_steering(&mut self, vehicle: GameRef, v: f32) -> bool {
        self.entities.get_mut(&vehicle).map(|e| e.steering = Some(v)).is_some()
    }
    fn pedals(&mut self, vehicle: GameRef) -> Option<[f32; 3]> {
        self.entities.get(&vehicle).and_then(|e| e.pedals)
    }
    fn set_pedals(&mut self, vehicle: GameRef, pedals: [f32; 3]) -> bool {
        self.entities.get_mut(&vehicle).map(|e| e.pedals = Some(pedals)).is_some()
    }
    fn steer_wheels(&mut self, vehicle: GameRef, bias: f32) {
        if let Some(e) = self.entities.get_mut(&vehicle) {
            e.steer = Some(bias);
        }
    }
    fn engine_on(&mut self, vehicle: GameRef) {
        if let Some(e) = self.entities.get_mut(&vehicle) {
            e.engine = true;
        }
    }
    fn vehicle_switches(&mut self, vehicle: GameRef) -> (u16, u16) {
        self.entities.get(&vehicle).map_or((0, 0), |e| e.switches)
    }
    fn vehicle_detail(&mut self, vehicle: GameRef) -> Option<VehicleDetail> {
        self.entities.get(&vehicle).and_then(|e| e.detail.clone())
    }
    /// Each change is logged and shown on the record, as the game would show it.
    fn vehicle_op(&mut self, vehicle: GameRef, op: &VehicleOp) {
        let Some(e) = self.entities.get_mut(&vehicle) else { return };
        e.vehicle_ops.push(op.clone());
        let d = e.detail.get_or_insert_with(VehicleDetail::default);
        let damage = |d: &mut VehicleDetail| d.has |= detail::DAMAGE;
        match op {
            VehicleOp::Switch { flag, on } => {
                e.switches.1 |= flag;
                if *on { e.switches.0 |= flag } else { e.switches.0 &= !flag }
            }
            VehicleOp::Repair => {
                (d.windows_broken, d.doors_open, d.doors_broken, d.tyres_burst) = (0, 0, 0, 0);
                (d.body_health, d.engine_health, d.petrol_health) = (1.0, 1.0, 1.0);
            }
            VehicleOp::Colours(c) => {
                d.has |= detail::COLOURS;
                d.colours = *c;
            }
            VehicleOp::Mod { slot, index } => {
                d.has |= detail::MODS;
                d.mods.retain(|m| m.0 != *slot);
                if *index >= 0 {
                    d.mods.push((*slot, *index));
                    d.mods.sort_by_key(|m| m.0);
                }
            }
            VehicleOp::Plate(p) => {
                d.has |= detail::PLATE;
                d.plate = p.clone();
            }
            VehicleOp::Livery(l) => {
                d.has |= detail::LIVERY;
                d.livery = *l;
            }
            VehicleOp::Fitted(items) => {
                d.has |= detail::FITTED;
                d.fitted = items.clone();
            }
            VehicleOp::Look { category, recipe } => {
                d.has |= detail::LOOKS;
                d.looks.retain(|l| l.0 != *category);
                d.looks.push((*category, *recipe));
                d.looks.sort_by_key(|l| l.0);
            }
            VehicleOp::Lock(l) => {
                d.has |= detail::LOCK;
                d.lock = *l;
            }
            VehicleOp::BreakWindow(i) => {
                damage(d);
                d.windows_broken |= 1 << i;
            }
            VehicleOp::BreakDoor(i) => {
                damage(d);
                d.doors_broken |= 1 << i;
            }
            VehicleOp::OpenDoor(i) => {
                damage(d);
                d.doors_open |= 1 << i;
            }
            VehicleOp::ShutDoor(i) => {
                damage(d);
                d.doors_open &= !(1 << i);
            }
            VehicleOp::BurstTyre(i) => {
                damage(d);
                d.tyres_burst |= 1 << i;
            }
            VehicleOp::FixTyre(i) => {
                damage(d);
                d.tyres_burst &= !(1 << i);
            }
            VehicleOp::BodyHealth(h) => {
                d.has |= detail::BODY_HEALTH;
                d.body_health = *h;
            }
            VehicleOp::EngineHealth(h) => {
                d.has |= detail::ENGINE_HEALTH;
                d.engine_health = *h;
            }
            VehicleOp::PetrolHealth(h) => {
                d.has |= detail::PETROL_HEALTH;
                d.petrol_health = *h;
            }
        }
    }
    fn suppress_population(&mut self) {
        self.suppressed += 1;
    }
    /// Every live vehicle near any of `at` (as Larp's listing: the game's own and vimp's alike).
    fn vehicles_near(&mut self, at: &[[f32; 3]], radius: f32) -> Vec<NearVehicle> {
        let near = |p: [f32; 3]| at.iter().any(|c| ((p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2) + (p[2] - c[2]).powi(2)).sqrt() <= radius);
        let cars: Vec<(GameRef, u64, [f32; 3])> =
            self.entities.iter().filter(|(_, e)| e.kind == EntityKind::Vehicle && e.health > 0 && near(e.pos)).map(|(r, e)| (*r, e.model, e.pos)).collect();
        cars.into_iter()
            .map(|(r, model, pos)| {
                let driven = self.local_vehicle == Some(r) || self.vehicle_driver(r).is_some();
                NearVehicle { entity: r, model, pos, driven }
            })
            .collect()
    }
    fn guard_replica(&mut self, vehicle: GameRef, on: bool) {
        if on {
            self.guarded.insert(vehicle);
        } else {
            self.guarded.remove(&vehicle);
        }
    }
    /// Taken by vimp: no longer the game's own (as a mission entity).
    fn adopt_vehicle(&mut self, vehicle: GameRef) {
        if let Some(e) = self.entities.get_mut(&vehicle) {
            e.ambient = false;
        }
        self.adopted.push(vehicle);
    }
    fn ped_enter(&mut self, ped: GameRef, vehicle: GameRef, seat: i8) -> bool {
        if self.board_tasks {
            self.boardings.push((ped, Some((vehicle, seat))));
        }
        self.board_tasks
    }
    fn ped_leave(&mut self, ped: GameRef, _vehicle: GameRef) -> bool {
        if self.board_tasks {
            self.boardings.push((ped, None));
        }
        self.board_tasks
    }
    fn ped_vehicle(&mut self, ped: GameRef) -> Option<(GameRef, i8)> {
        self.entities.get(&ped).and_then(|e| e.vehicle)
    }
    fn vehicle_driver(&mut self, vehicle: GameRef) -> Option<GameRef> {
        self.entities.iter().find(|(_, e)| e.vehicle == Some((vehicle, -1))).map(|(r, _)| *r)
    }
    fn wanted_level(&mut self) -> Option<u8> {
        self.wanted
    }
    fn clear_wanted(&mut self) {
        if self.wanted.is_some() {
            self.wanted = Some(0);
        }
        self.wanted_clears += 1;
    }
    fn blip_entity(&mut self, entity: GameRef) -> Option<GameRef> {
        self.next_blip += 1;
        let b = [0xB000 + self.next_blip, 0];
        self.blips.push((b, Some(entity), None));
        Some(b)
    }
    fn blip_coords(&mut self, pos: [f32; 3]) -> Option<GameRef> {
        self.next_blip += 1;
        let b = [0xB000 + self.next_blip, 0];
        self.blips.push((b, None, Some(pos)));
        Some(b)
    }
    fn remove_blip(&mut self, blip: GameRef) {
        self.blips.retain(|b| b.0 != blip);
    }
    fn mission_status(&mut self) -> Option<(u32, u16, Option<[f32; 3]>)> {
        self.mission
    }
    fn cutscene(&mut self) -> Option<u32> {
        self.cutscene
    }
    fn skip_cutscene(&mut self) {
        self.skips += 1;
        self.cutscene = None;
    }
    fn is_own_prop_near(&mut self, e: GameRef, at: [f32; 3], radius: f32) -> bool {
        self.own_props.contains(&e) && self.entities.get(&e).is_some_and(|x| ((x.pos[0] - at[0]).powi(2) + (x.pos[1] - at[1]).powi(2) + (x.pos[2] - at[2]).powi(2)).sqrt() <= radius)
    }
    fn scare_peds(&mut self, from: GameRef, at: [f32; 3], radius: f32) -> usize {
        let near = |p: [f32; 3]| ((p[0] - at[0]).powi(2) + (p[1] - at[1]).powi(2) + (p[2] - at[2]).powi(2)).sqrt() <= radius;
        let peds: Vec<GameRef> = self.entities.iter().filter(|(_, e)| e.ambient && e.kind == EntityKind::Ped && e.vehicle.is_none() && near(e.pos)).map(|(r, _)| *r).collect();
        for p in &peds {
            self.scared.push((from, *p));
        }
        peds.len()
    }
    fn entering(&mut self, ped: GameRef) -> Option<(GameRef, i8)> {
        if Some(ped) == self.player { self.local_entering } else { None }
    }
    fn seat_occupant(&mut self, vehicle: GameRef, seat: i8) -> Option<GameRef> {
        self.entities.iter().find(|(_, e)| e.vehicle == Some((vehicle, seat))).map(|(r, _)| *r)
    }
    fn stop_tasks(&mut self, ped: GameRef) {
        if Some(ped) == self.player && !self.stubborn_entering {
            self.local_entering = None;
        }
    }
    fn free_seat(&mut self, vehicle: GameRef) -> Option<i8> {
        let n = self.passenger_seats.get(&vehicle).copied().unwrap_or(3);
        let local = (self.local_vehicle == Some(vehicle)).then(|| self.local_seat.unwrap_or(-1));
        (0..n).find(|&s| local != Some(s) && !self.entities.values().any(|e| e.vehicle == Some((vehicle, s))))
    }
    fn clock(&mut self) -> Option<(u8, u8, u8)> {
        self.clock
    }
    fn set_clock(&mut self, hours: u8, minutes: u8, seconds: u8) {
        self.clock = Some((hours, minutes, seconds));
        self.clock_sets.push((hours, minutes, seconds));
    }
    fn pause_clock(&mut self, paused: bool) {
        self.clock_paused = paused;
    }
    fn weather(&mut self) -> Option<(u32, u32, f32)> {
        Some(self.weather_state)
    }
    fn set_weather(&mut self, weather: u32, transition_s: f32) {
        // A change over time shows the old weather blending toward the new one.
        self.weather_state = if transition_s > 0.0 { (self.weather_state.1, weather, 0.0) } else { (weather, weather, 0.0) };
        self.weather_sets.push((weather, transition_s));
    }
    fn freeze_weather(&mut self, frozen: bool) {
        self.weather_frozen = frozen;
    }
    fn worn_look(&mut self, ped: GameRef) -> Option<Vec<u64>> {
        self.entities.get(&ped).map(|e| e.look.clone())
    }
    fn apply_look(&mut self, ped: GameRef, items: &[u64]) {
        if let Some(e) = self.entities.get_mut(&ped) {
            e.look = items.to_vec();
            e.looks_applied += 1;
        }
    }
    fn release_world(&mut self) {
        self.clock_paused = false;
        self.weather_frozen = false;
        self.world_released += 1;
    }
    fn teleport_local(&mut self, pos: [f32; 3], heading: f32) {
        self.teleports.push((pos, heading));
        self.local.pos = pos;
        if !heading.is_nan() {
            self.local.heading = heading;
        }
    }
    fn ground_loaded(&mut self) -> bool {
        !self.ground_missing
    }
    fn hold_local(&mut self, on: bool) {
        self.held = on;
    }
    fn show_menu(&mut self, text: Option<&str>) {
        self.menu = text.map(str::to_string);
    }
    fn show_hud(&mut self, text: Option<&str>) {
        self.hud = text.map(str::to_string);
    }
    fn hold_input(&mut self, on: bool) {
        self.holding = on;
    }
    fn invoke(&mut self, hash: u64, args: &[u64]) -> [u64; 4] {
        self.calls.push((hash, args.to_vec()));
        self.answers.get(&hash).copied().unwrap_or([0; 4])
    }
    fn native_exists(&mut self, hash: u64) -> bool {
        self.answers.contains_key(&hash)
    }
    fn log(&mut self, line: &str) {
        self.logs.push(line.to_string());
    }
}
