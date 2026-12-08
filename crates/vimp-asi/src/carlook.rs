//! GTA VI car looks: paint, neon, window tint and styling are "recipes" (joaat hashes of names such
//! as EXTERIOR_PAINT1_COLOUR_BLACK), one per look category. This build has no colour, mod or livery
//! setter; the scripts style cars with these natives (all unnamed in the native table):
//! - 0xF8D9720AB9633C40(vehicle, recipe) puts a recipe on (handler 0x4A7E390). It only queues it on
//!   the car's look component (+0x288); the component's own update (0x3DE1000 -> 0x3DEB3E0, called
//!   from the per-object update 0x29D1780) applies the queue, for any car, not only a script's;
//! - 0xBAF45734DD937C4E(vehicle, recipe) takes one off (0x4A8CF40);
//! - 0xAC7E989CA0303B7A(recipe) is its category, -1 when the game does not know the recipe;
//! - 0x5F92584040AFFA8B(vehicle, category) is the recipe a car wears in a category, 0 none, -1 no
//!   vehicle (0x4A82780; the game's scripts reads it like this before it swaps a recipe).
//!
//! The categories are not listed anywhere a plugin can ask, so they are found once from recipes the
//! VI Menu research named (paints, neons, tint, mod-shop and ambient styling). An owner reads its car's
//! recipe in each category (one car per frame at most, each car every few seconds) and sends them;
//! a replica takes off what it wears in a category and puts on the owner's. Whether each change took
//! is read back two seconds later and logged (the first few), so a session shows if it works.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use vimp_client::GameRef;
use vimp_proto::model::joaat;

pub const ADD: u64 = 0xF8D9_720A_B963_3C40;
pub const REMOVE: u64 = 0xBAF4_5734_DD93_7C4E;
pub const CATEGORY: u64 = 0xAC7E_989C_A030_3B7A;
pub const IN_CATEGORY: u64 = 0x5F92_5840_40AF_FA8B;

/// The natives' -1 (low 32 bits).
const NONE: u32 = 0xFFFF_FFFF;
/// A car's looks are read again after this long.
const READ_EVERY: Duration = Duration::from_secs(3);
/// At most one car's looks are read in this long (a frame).
const READ_GAP: Duration = Duration::from_millis(15);
/// A cached car not asked about for this long is forgotten.
const FORGET: Duration = Duration::from_secs(30);
/// A change is read back after this long.
const CHECK_AFTER: Duration = Duration::from_secs(2);
/// Log lines about single changes, at most.
const MAX_LOG: u32 = 60;

/// Recipes whose categories are the ones synced (VI Menu's vehicle research, vi_vehicle_data.hpp).
const SEEDS: &[&str] = &[
    "EXTERIOR_PAINT1_COLOUR_BLACK",
    "EXTERIOR_PAINT1_COLOUR_WHITE",
    "EXTERIOR_PAINT2_COLOUR_DARK_RED",
    "EXTERIOR_PAINT2_COLOUR_NAUTICAL_BLUE",
    "EXTERIOR_PAINT_PREMIX_SILVER",
    "EXTERIOR_PAINT_PREMIX_PURE_BLACK",
    "EXTERIOR_NEON_COLORMATCH_SINGLE_BLUE",
    "EXTERIOR_NEON_COLORMATCH_SINGLE_PINK",
    "GLOBAL_WINDOW_TINT_BLACKOUT",
    "GLOBAL_MODSHOP_STYLING_DONK",
    "GLOBAL_MODSHOP_STYLING_LOWRIDER",
    "GLOBAL_MODSHOP_STYLING_RACE",
    "GLOBAL_MODSHOP_STYLING_VINYL",
    "GLOBAL_AMBIENT_STYLING_BEATER",
    "GLOBAL_AMBIENT_STYLING_DEALERSHIP_HIGH",
    "GLOBAL_AMBIENT_STYLING_FLEX_CHROME",
    "GLOBAL_AMBIENT_STYLING_MILITARY",
    "GLOBAL_AMBIENT_STYLING_OCEANDRIVE",
    "GLOBAL_AMBIENT_STYLING_PASTEL_PAINT_ONLY",
    "GLOBAL_AMBIENT_STYLING_WRECK",
];

/// The game, as the look code needs it.
pub trait Calls {
    /// A native by hash; None when this build has no such native.
    fn call(&mut self, hash: u64, args: &[u64]) -> Option<[u64; 4]>;
    fn log(&mut self, line: &str);
}

struct Check {
    vehicle: GameRef,
    category: u32,
    want: u32,
    had: u32,
    due: Instant,
}

#[derive(Default)]
pub struct CarLooks {
    /// The look categories, once found (empty: none, looks are not synced).
    categories: Option<Vec<u32>>,
    cache: HashMap<GameRef, (Instant, Vec<(u32, u32)>)>,
    last_read: Option<Instant>,
    checks: Vec<Check>,
    logged: u32,
    /// Changes asked and how many took (read back), for the log.
    asked: u32,
    took: u32,
}

fn veh_args(v: GameRef, x: u32) -> [u64; 3] {
    [v[0], v[1], u64::from(x)]
}

impl CarLooks {
    fn categories(&mut self, c: &mut dyn Calls) -> &[u32] {
        if self.categories.is_none() {
            let mut cats: Vec<u32> = Vec::new();
            let mut unknown = 0;
            for s in SEEDS {
                match c.call(CATEGORY, &[u64::from(joaat(s))]).map(|r| r[0] as u32) {
                    Some(NONE) => unknown += 1,
                    Some(cat) => {
                        if !cats.contains(&cat) {
                            cats.push(cat);
                        }
                    }
                    None => {
                        c.log("vimp: car looks: this build has no recipe category native; looks are not synced");
                        self.categories = Some(Vec::new());
                        return &[];
                    }
                }
            }
            cats.sort_unstable();
            let list: Vec<String> = cats.iter().map(|c| format!("{c:08X}")).collect();
            c.log(&format!(
                "vimp: car looks: {} categories from {} known recipes ({unknown} unknown to the game): {}",
                cats.len(),
                SEEDS.len(),
                list.join(" ")
            ));
            self.categories = Some(cats);
        }
        self.categories.as_deref().unwrap_or(&[])
    }

    /// The recipe `v` wears in `category`: Some(0) none, None unreadable.
    fn wears(c: &mut dyn Calls, v: GameRef, category: u32) -> Option<u32> {
        c.call(IN_CATEGORY, &veh_args(v, category)).map(|r| r[0] as u32).filter(|&r| r != NONE)
    }

    /// An owned car's looks for its detail: cached for a few seconds, one car read per frame.
    pub fn read(&mut self, c: &mut dyn Calls, v: GameRef, now: Instant) -> Option<Vec<(u32, u32)>> {
        let fresh = self.cache.get(&v).is_some_and(|(at, _)| now.duration_since(*at) < READ_EVERY);
        let busy = self.last_read.is_some_and(|t| now.duration_since(t) < READ_GAP);
        if !fresh && !busy {
            self.last_read = Some(now);
            let cats = self.categories(c).to_vec();
            let looks: Vec<(u32, u32)> = cats.iter().filter_map(|&cat| Self::wears(c, v, cat).map(|r| (cat, r))).collect();
            if looks.is_empty() {
                self.cache.remove(&v);
            } else {
                self.cache.insert(v, (now, looks));
            }
            self.cache.retain(|_, (at, _)| now.duration_since(*at) < FORGET);
        }
        self.cache.get(&v).map(|(_, l)| l.clone())
    }

    /// A replica wears `recipe` (0: nothing) in `category`: what it wears there now comes off first.
    pub fn apply(&mut self, c: &mut dyn Calls, v: GameRef, category: u32, recipe: u32, now: Instant) {
        let Some(had) = Self::wears(c, v, category) else {
            self.note(c, &format!("vimp: car look: category {category:08X} on a replica is unreadable; {recipe:08X} not put on"));
            return;
        };
        if had == recipe {
            return;
        }
        if had != 0 {
            c.call(REMOVE, &veh_args(v, had));
        }
        if recipe != 0 {
            c.call(ADD, &veh_args(v, recipe));
        }
        self.asked += 1;
        self.checks.retain(|k| !(k.vehicle == v && k.category == category));
        self.checks.push(Check { vehicle: v, category, want: recipe, had, due: now + CHECK_AFTER });
    }

    /// Reads back the changes made two seconds ago.
    pub fn tick(&mut self, c: &mut dyn Calls, now: Instant) {
        if self.checks.iter().all(|k| k.due > now) {
            return;
        }
        let due: Vec<Check> = self.checks.extract_if(.., |k| k.due <= now).collect();
        for k in due {
            let Some(is) = Self::wears(c, k.vehicle, k.category) else { continue };
            let took = is == k.want;
            if took {
                self.took += 1;
            }
            let line = format!(
                "vimp: car look: category {:08X}: {:08X} -> {:08X}: {} ({} of {} changes took)",
                k.category,
                k.had,
                k.want,
                if took { "took".to_string() } else { format!("wears {is:08X}, did not take") },
                self.took,
                self.asked
            );
            self.note(c, &line);
        }
    }

    fn note(&mut self, c: &mut dyn Calls, line: &str) {
        if self.logged < MAX_LOG {
            c.log(line);
        } else if self.logged == MAX_LOG {
            c.log("vimp: car look: further changes are not logged");
        }
        self.logged = self.logged.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cars and the recipe each wears per category; a change applies at once.
    #[derive(Default)]
    struct Fake {
        cats: HashMap<u32, u32>,
        cars: HashMap<GameRef, HashMap<u32, u32>>,
        calls: Vec<u64>,
        logs: Vec<String>,
        lazy: bool,
    }

    impl Calls for Fake {
        fn call(&mut self, hash: u64, a: &[u64]) -> Option<[u64; 4]> {
            self.calls.push(hash);
            let v = [a[0], a.get(1).copied().unwrap_or(0)];
            let r = match hash {
                CATEGORY => u64::from(*self.cats.get(&(a[0] as u32)).unwrap_or(&NONE)),
                IN_CATEGORY => self.cars.get(&v).map_or(u64::from(NONE), |c| u64::from(*c.get(&(a[2] as u32)).unwrap_or(&0))),
                ADD | REMOVE if self.lazy => 0,
                ADD => {
                    let rec = a[2] as u32;
                    let cat = self.cats[&rec];
                    self.cars.entry(v).or_default().insert(cat, rec);
                    0
                }
                REMOVE => {
                    let rec = a[2] as u32;
                    let cat = self.cats[&rec];
                    self.cars.entry(v).or_default().retain(|k, r| !(*k == cat && *r == rec));
                    0
                }
                _ => return None,
            };
            Some([r, 0, 0, 0])
        }
        fn log(&mut self, line: &str) {
            self.logs.push(line.into());
        }
    }

    fn fake() -> Fake {
        let mut f = Fake::default();
        // Paints share category 1, neon 2, the rest of the seeds are unknown.
        for s in ["EXTERIOR_PAINT1_COLOUR_BLACK", "EXTERIOR_PAINT1_COLOUR_WHITE"] {
            f.cats.insert(joaat(s), 1);
        }
        f.cats.insert(joaat("EXTERIOR_NEON_COLORMATCH_SINGLE_BLUE"), 2);
        f.cats.insert(joaat("EXTERIOR_NEON_COLORMATCH_SINGLE_PINK"), 2);
        f
    }

    #[test]
    fn owner_reads_per_category_and_caches() {
        let mut f = fake();
        let car = [5, 6];
        f.cars.insert(car, HashMap::from([(1, joaat("EXTERIOR_PAINT1_COLOUR_WHITE"))]));
        let mut l = CarLooks::default();
        let t = Instant::now();
        assert_eq!(l.read(&mut f, car, t), Some(vec![(1, joaat("EXTERIOR_PAINT1_COLOUR_WHITE")), (2, 0)]));
        assert!(f.logs[0].contains("2 categories"), "{:?}", f.logs);
        let n = f.calls.len();
        assert_eq!(l.read(&mut f, car, t + Duration::from_secs(1)), Some(vec![(1, joaat("EXTERIOR_PAINT1_COLOUR_WHITE")), (2, 0)]));
        assert_eq!(f.calls.len(), n, "cached");
        // Another car in the same frame waits.
        f.cars.insert([7, 8], HashMap::new());
        assert_eq!(l.read(&mut f, [7, 8], t + Duration::from_millis(5)), None);
        assert_eq!(l.read(&mut f, [7, 8], t + Duration::from_millis(1100)), Some(vec![(1, 0), (2, 0)]));
        // A car the game cannot read is not sent.
        assert_eq!(l.read(&mut f, [9, 9], t + Duration::from_secs(5)), None);
    }

    #[test]
    fn replica_swaps_and_reads_back() {
        let mut f = fake();
        let car = [1, 2];
        let (black, white) = (joaat("EXTERIOR_PAINT1_COLOUR_BLACK"), joaat("EXTERIOR_PAINT1_COLOUR_WHITE"));
        f.cars.insert(car, HashMap::from([(1, white)]));
        let mut l = CarLooks::default();
        let t = Instant::now();
        l.apply(&mut f, car, 1, black, t);
        assert_eq!(f.cars[&car][&1], black);
        assert_eq!(f.calls.iter().filter(|&&h| h == REMOVE).count(), 1, "white off first");
        l.apply(&mut f, car, 1, black, t);
        assert_eq!(f.calls.iter().filter(|&&h| h == ADD).count(), 1, "already worn: nothing called");
        l.tick(&mut f, t + Duration::from_secs(3));
        assert!(f.logs.last().unwrap().contains("took (1 of 1"), "{:?}", f.logs);
        // Off: none in that category.
        l.apply(&mut f, car, 1, 0, t);
        assert_eq!(f.cars[&car].get(&1), None);
    }

    #[test]
    fn a_change_that_does_not_take_is_logged() {
        let mut f = fake();
        f.lazy = true;
        let car = [1, 2];
        f.cars.insert(car, HashMap::new());
        let mut l = CarLooks::default();
        let t = Instant::now();
        l.apply(&mut f, car, 2, joaat("EXTERIOR_NEON_COLORMATCH_SINGLE_PINK"), t);
        l.tick(&mut f, t + Duration::from_secs(1));
        assert!(f.logs.is_empty(), "not yet");
        l.tick(&mut f, t + Duration::from_secs(3));
        assert!(f.logs[0].contains("did not take (0 of 1"), "{:?}", f.logs);
    }
}
