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

//!
//! **Fitted items** (ReVIved-MP, DerpyLeader: a GTA VI car's look *is* its list of fitted items,
//! 130-160 per car, paint among them; copied with the add and remove natives above, their copies
//! matched 52 of 52). The list is read from the car's appearance component (the title's lookup by
//! object id at RVA 0x4E68150; u32 count at +0x304, a pointer at +0x308 to item pointers, each
//! item's hash at +0x20, the list the add and remove natives search). An owner sends it whole; a
//! replica has what it lacks added and what the owner's car lacks taken off, starting
//! [`FIT_FIRST`] after the list arrives (a car just made settles first), read back [`FIT_AGAIN`]
//! later and worked on again while items are off, [`FIT_PASSES`] passes at most.
//! When the list is readable it replaces the per-category recipes above.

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

/// A replica's fitted list is read back and worked on again this long after a pass.
pub const FIT_AGAIN: Duration = Duration::from_secs(2);
/// Passes at most for one wanted list.
pub const FIT_PASSES: u32 = 4;
/// The first pass waits this long after the list arrives.
pub const FIT_FIRST: Duration = Duration::from_millis(1500);
/// A car whose list cannot be read is tried this many times before it is left.
const FIT_UNREADABLE: u32 = 5;
/// Add and remove calls at most per tick, all replicas together.
const FIT_CALLS_PER_TICK: usize = 40;

const COMPONENT: usize = 0x4E6_8150;
const COMPONENT_HEAD: [u8; 28] = *b"\x89\xc8\x25\x00\x00\x3e\x00\x3d\x00\x00\x04\x00\x75\x3a\x81\xe1\xff\xff\x01\x00\x0f\xaf\x0d\x79\x5e\xd5\x05\x48";

/// What to take off and what to add for a car that has `have` to have `want` (both sorted).
pub fn fit_diff(have: &[u32], want: &[u32]) -> (Vec<u32>, Vec<u32>) {
    let off = have.iter().copied().filter(|h| want.binary_search(h).is_err()).collect();
    let on = want.iter().copied().filter(|w| have.binary_search(w).is_err()).collect();
    (off, on)
}

/// The items fitted to the car whose appearance component is at `comp`, sorted (None: not
/// readable). `read(addr, buf)` is false where memory cannot be read.
pub fn parse_fitted(comp: u64, read: &mut dyn FnMut(u64, &mut [u8]) -> bool) -> Option<Vec<u32>> {
    let (mut n, mut list) = ([0u8; 4], [0u8; 8]);
    if comp < 0x10000 || !read(comp + 0x304, &mut n) || !read(comp + 0x308, &mut list) {
        return None;
    }
    let n = u32::from_le_bytes(n) as usize;
    if n > vimp_proto::MAX_FITTED {
        return None;
    }
    let list = u64::from_le_bytes(list);
    if n == 0 {
        return Some(Vec::new());
    }
    let mut ptrs = vec![0u8; n * 8];
    if list < 0x10000 || !read(list, &mut ptrs) {
        return None;
    }
    let mut items = Vec::with_capacity(n);
    for p in ptrs.chunks_exact(8) {
        let p = u64::from_le_bytes(p.try_into().ok()?);
        let mut h = [0u8; 4];
        if p < 0x10000 || !read(p + 0x20, &mut h) {
            return None;
        }
        items.push(u32::from_le_bytes(h));
    }
    items.sort_unstable();
    items.dedup();
    Some(items)
}

/// The items fitted to `v` now (None: not this build, not a vehicle, not readable).
pub fn fitted(v: GameRef) -> Option<Vec<u32>> {
    crate::vehctl::with_object(v, |base, object| {
        static OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let ok = *OK.get_or_init(|| {
            let mut b = [0u8; 28];
            crate::look::guarded_read((base + COMPONENT) as u64, &mut b) && b == COMPONENT_HEAD
        });
        if !ok {
            return None;
        }
        // SAFETY: the title's component lookup (bytes checked) with a live vehicle's id, under the
        // script lock (`with_object`), as the title's look code calls it; then guarded reads.
        let comp = unsafe {
            let lookup: unsafe extern "C" fn(u32) -> u64 = std::mem::transmute(base + COMPONENT);
            lookup(crate::vehctl::object_id(object))
        };
        parse_fitted(comp, &mut crate::look::guarded_read)
    })
    .flatten()
}

struct Fit {
    want: Vec<u32>,
    due: Instant,
    pass: u32,
    /// Reads that failed in a row.
    unread: u32,
}

/// Replicas being given their owner's fitted list.
#[derive(Default)]
pub struct Fits {
    jobs: HashMap<GameRef, Fit>,
    /// Lists fitted in full, lists left with items off, for the log.
    done: u32,
    short: u32,
    logged: u32,
}

impl Fits {
    /// `v` should have exactly `want` (sorted) fitted.
    pub fn set(&mut self, v: GameRef, want: Vec<u32>, now: Instant) {
        if self.jobs.get(&v).is_some_and(|f| f.want == want) {
            return;
        }
        self.jobs.insert(v, Fit { want, due: now + FIT_FIRST, pass: 0, unread: 0 });
    }

    pub fn has(&self, v: GameRef) -> bool {
        self.jobs.contains_key(&v)
    }

    /// Works the due replicas: `have(v)` reads a car's list (None: gone or not readable now).
    pub fn tick(&mut self, c: &mut dyn Calls, have: &mut dyn FnMut(GameRef) -> Option<Vec<u32>>, now: Instant) {
        let mut calls = 0;
        let due: Vec<GameRef> = self.jobs.iter().filter(|(_, f)| f.due <= now).map(|(v, _)| *v).collect();
        for v in due {
            if calls >= FIT_CALLS_PER_TICK {
                break;
            }
            let Some(f) = self.jobs.get_mut(&v) else { continue };
            let Some(h) = have(v) else {
                f.unread += 1;
                f.due = now + FIT_AGAIN;
                if f.unread >= FIT_UNREADABLE {
                    self.jobs.remove(&v);
                }
                continue;
            };
            f.unread = 0;
            let (off, on) = fit_diff(&h, &f.want);
            let left = off.len() + on.len();
            if left == 0 || f.pass >= FIT_PASSES {
                let pass = f.pass;
                self.jobs.remove(&v);
                let line = if left == 0 {
                    self.done += 1;
                    format!("vimp: car look: a replica has its owner's {} fitted items (pass {pass})", h.len())
                } else {
                    self.short += 1;
                    format!("vimp: car look: a replica has {left} items off its owner's after {pass} passes")
                };
                if self.logged < MAX_LOG {
                    self.logged += 1;
                    c.log(&format!("{line} ({} lists fitted, {} short)", self.done, self.short));
                }
                continue;
            }
            for item in &off {
                c.call(REMOVE, &veh_args(v, *item));
            }
            for item in &on {
                c.call(ADD, &veh_args(v, *item));
            }
            calls += left;
            f.pass += 1;
            f.due = now + FIT_AGAIN;
        }
    }
}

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

    #[test]
    fn fitted_lists_are_read_and_diffed() {
        // A component with 3 items, its list, then the items (hash at +0x20).
        let mut mem: HashMap<u64, u8> = HashMap::new();
        let mut put = |at: u64, b: &[u8]| {
            for (i, x) in b.iter().enumerate() {
                mem.insert(at + i as u64, *x);
            }
        };
        put(0x10_1000 + 0x304, &3u32.to_le_bytes());
        put(0x10_1000 + 0x308, &0x10_2000u64.to_le_bytes());
        for (i, h) in [30u32, 10, 20].iter().enumerate() {
            let item = 0x10_3000 + 0x100 * i as u64;
            put(0x10_2000 + 8 * i as u64, &item.to_le_bytes());
            put(item + 0x20, &h.to_le_bytes());
        }
        let mut read = |a: u64, buf: &mut [u8]| {
            for (i, b) in buf.iter_mut().enumerate() {
                match mem.get(&(a + i as u64)) {
                    Some(x) => *b = *x,
                    None => return false,
                }
            }
            true
        };
        assert_eq!(parse_fitted(0x10_1000, &mut read), Some(vec![10, 20, 30]));
        assert_eq!(parse_fitted(0x10_5000, &mut read), None, "unreadable");
        assert_eq!(parse_fitted(0, &mut read), None);
        assert_eq!(fit_diff(&[1, 2, 3], &[2, 3, 4]), (vec![1], vec![4]));
        assert_eq!(fit_diff(&[1, 2], &[1, 2]), (vec![], vec![]));
    }

    /// The car's list, where add and remove apply at once (or never, `lazy`).
    struct FitFake {
        cars: HashMap<GameRef, Vec<u32>>,
        lazy: bool,
        calls: usize,
        logs: Vec<String>,
    }

    impl Calls for FitFake {
        fn call(&mut self, hash: u64, a: &[u64]) -> Option<[u64; 4]> {
            self.calls += 1;
            if !self.lazy {
                let list = self.cars.entry([a[0], a[1]]).or_default();
                let item = a[2] as u32;
                match hash {
                    ADD if !list.contains(&item) => list.push(item),
                    REMOVE => list.retain(|i| *i != item),
                    _ => {}
                }
                list.sort_unstable();
            }
            Some([0; 4])
        }
        fn log(&mut self, line: &str) {
            self.logs.push(line.into());
        }
    }

    #[test]
    fn a_replica_is_fitted_with_its_owners_list() {
        let car = [1, 2];
        let mut f = FitFake { cars: HashMap::from([(car, vec![1, 2, 3])]), lazy: false, calls: 0, logs: Vec::new() };
        let mut fits = Fits::default();
        let t = Instant::now();
        fits.set(car, vec![2, 3, 4, 5], t);
        let tick = |fits: &mut Fits, f: &mut FitFake, at: Instant| {
            let cars = f.cars.clone();
            fits.tick(f, &mut |v| cars.get(&v).cloned(), at);
        };
        tick(&mut fits, &mut f, t);
        assert_eq!(f.calls, 0, "a new car settles first");
        let t = t + FIT_FIRST;
        tick(&mut fits, &mut f, t);
        assert_eq!(f.cars[&car], vec![2, 3, 4, 5]);
        assert_eq!(f.calls, 3, "one off, two on");
        tick(&mut fits, &mut f, t + Duration::from_millis(500));
        assert!(fits.has(car), "read back only after FIT_AGAIN");
        tick(&mut fits, &mut f, t + FIT_AGAIN);
        assert!(!fits.has(car), "done");
        assert!(f.logs[0].contains("owner's 4 fitted items"), "{:?}", f.logs);
        // The same list again: nothing to do.
        fits.set(car, vec![2, 3, 4, 5], t);
        tick(&mut fits, &mut f, t + FIT_AGAIN * 2);
        assert_eq!(f.calls, 3);

        // Items that never take: FIT_PASSES passes, then left.
        let mut f = FitFake { cars: HashMap::from([(car, vec![1])]), lazy: true, calls: 0, logs: Vec::new() };
        let mut fits = Fits::default();
        fits.set(car, vec![7, 8], t);
        for i in 0..8 {
            tick(&mut fits, &mut f, t + FIT_FIRST + FIT_AGAIN * i);
        }
        assert!(!fits.has(car));
        assert_eq!(f.calls, 3 * FIT_PASSES as usize, "every pass");
        assert!(f.logs[0].contains("3 items off its owner's after 4 passes"), "{:?}", f.logs);
        // A car not readable for a moment is tried again; one that stays so is left.
        fits.set([9, 9], vec![1], t);
        tick(&mut fits, &mut f, t + FIT_FIRST);
        assert!(fits.has([9, 9]), "tried again");
        f.cars.insert([9, 9], vec![]);
        f.lazy = false;
        tick(&mut fits, &mut f, t + FIT_FIRST + FIT_AGAIN);
        assert_eq!(f.cars[&[9, 9]], vec![1], "fitted once readable");
        fits.set([8, 8], vec![1], t);
        for i in 0..6 {
            tick(&mut fits, &mut f, t + FIT_FIRST + FIT_AGAIN * i);
        }
        assert!(!fits.has([8, 8]), "never readable: left");
    }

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
