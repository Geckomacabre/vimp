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
//! The categories are joaat hashes of their names, constants in the game's scripts
//! ([`CATEGORIES`]): PAINT1_COLOUR and PAINT2_COLOUR (passed to the in-category native together,
//! each recipe then turned into its RGB to compare the two paints) and LIVERY (read, then taken
//! off); PAINT3_COLOUR and PAINT1_TYPE are compared with recipes' categories beside them. They
//! are always synced. Further categories are
//! looked up once from recipes the VI Menu research named (neons, tint, styling); in this build the
//! game knows none of those names (all 20 come back -1), so those add nothing for now.
//! An owner reads its car's recipe in each category (one car per frame at most, each car every few
//! seconds) and sends them; a replica takes off what it wears in a category and puts on the
//! owner's. Every change is read back two seconds later: one that did not take, or a car not
//! readable yet (just made), is tried again a few times. The first few are logged, so a session
//! shows whether it works. All of it is plain natives on the plugin's script thread: nothing here
//! takes the script lock.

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
/// A change that did not take (or a car not readable yet) is made again this many times at most.
const APPLY_TRIES: u32 = 4;
/// A replica not readable this many times in a row is left.
const APPLY_UNREADABLE: u32 = 5;
/// Owned cars whose read looks are logged, at most.
const MAX_READ_LOG: u32 = 8;
/// A read of one car's looks taking this long is slow; after [`SLOW_READS`] of them owners stop
/// reading (a few natives should take microseconds).
const SLOW_READ: Duration = Duration::from_millis(30);
const SLOW_READS: u32 = 3;

/// Look categories from the game's scripts (joaat of the name; the scripts' constant in the
/// comments): synced whether or not the category native knows them.
pub const CATEGORIES: &[&str] = &[
    // 0xFDB508CB, 0x96853611: passed to the in-category native together, then each recipe's RGB
    // compared.
    "PAINT1_COLOUR",
    "PAINT2_COLOUR",
    // 0x5A3D8325, 0xC22B0BD3: not seen passed to it; compared, beside the paints and the livery,
    // with the category the category native returns for a recipe.
    "PAINT3_COLOUR",
    "PAINT1_TYPE",
    // 0x805D8F10: passed to it for a model's livery, and that recipe taken off.
    "LIVERY",
];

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

/// A replica's wish in one category: made, read back when `due`, made again while it does not take.
struct Want {
    vehicle: GameRef,
    category: u32,
    want: u32,
    /// What the replica wore before the first try (for the log).
    had: u32,
    due: Instant,
    /// Times the change was made.
    tries: u32,
    /// Reads that failed in a row.
    unread: u32,
}

#[derive(Default)]
pub struct CarLooks {
    /// The look categories, once found.
    categories: Option<Vec<u32>>,
    cache: HashMap<GameRef, (Instant, Vec<(u32, u32)>)>,
    last_read: Option<Instant>,
    wants: Vec<Want>,
    logged: u32,
    /// Changes asked and how many took (read back), for the log.
    asked: u32,
    took: u32,
    /// Owned cars' reads logged, slow reads seen, and whether reading stopped for them.
    reads_logged: u32,
    slow: u32,
    stopped: bool,
}

fn veh_args(v: GameRef, x: u32) -> [u64; 3] {
    [v[0], v[1], u64::from(x)]
}

impl CarLooks {
    fn categories(&mut self, c: &mut dyn Calls) -> &[u32] {
        if self.categories.is_none() {
            let mut cats: Vec<u32> = CATEGORIES.iter().map(|n| joaat(n)).collect();
            let fixed = cats.len();
            let mut unknown = 0;
            let mut no_native = false;
            for s in SEEDS {
                match c.call(CATEGORY, &[u64::from(joaat(s))]).map(|r| r[0] as u32) {
                    Some(NONE) => unknown += 1,
                    Some(cat) => {
                        if !cats.contains(&cat) {
                            cats.push(cat);
                        }
                    }
                    None => {
                        no_native = true;
                        break;
                    }
                }
            }
            cats.sort_unstable();
            let list: Vec<String> = cats.iter().map(|c| format!("{c:08X}")).collect();
            let seeds = if no_native {
                "no recipe category native".to_string()
            } else {
                format!("{} more from {} known recipes ({unknown} unknown to the game)", cats.len() - fixed, SEEDS.len())
            };
            c.log(&format!("vimp: car looks: {} categories, {fixed} from the game's scripts (paint, livery), {seeds}: {}", cats.len(), list.join(" ")));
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
        if self.stopped {
            return None;
        }
        let fresh = self.cache.get(&v).is_some_and(|(at, _)| now.duration_since(*at) < READ_EVERY);
        let busy = self.last_read.is_some_and(|t| now.duration_since(t) < READ_GAP);
        if !fresh && !busy {
            self.last_read = Some(now);
            let cats = self.categories(c).to_vec();
            let started = Instant::now();
            let looks: Vec<(u32, u32)> = cats.iter().filter_map(|&cat| Self::wears(c, v, cat).map(|r| (cat, r))).collect();
            let took = started.elapsed();
            if self.reads_logged < MAX_READ_LOG {
                self.reads_logged += 1;
                let list: Vec<String> = looks.iter().map(|(k, r)| format!("{k:08X}={r:08X}")).collect();
                c.log(&format!("vimp: car looks: an owned car wears {} ({} of {} categories readable, {} us)", list.join(" "), looks.len(), cats.len(), took.as_micros()));
            }
            if self.read_took(c, took) {
                return None;
            }
            if looks.is_empty() {
                self.cache.remove(&v);
            } else {
                self.cache.insert(v, (now, looks));
            }
            self.cache.retain(|_, (at, _)| now.duration_since(*at) < FORGET);
        }
        self.cache.get(&v).map(|(_, l)| l.clone())
    }

    /// Counts a read that took `took`: [`SLOW_READS`] slow ones in a row stop owners' reads for
    /// the session (true then). A fast read resets the count, so a single hitch now and then
    /// never does.
    fn read_took(&mut self, c: &mut dyn Calls, took: Duration) -> bool {
        if took < SLOW_READ {
            self.slow = 0;
            return false;
        }
        self.slow += 1;
        if self.slow < SLOW_READS {
            return false;
        }
        self.stopped = true;
        self.cache.clear();
        c.log(&format!("vimp: car looks: {} reads in a row took {} ms or more (the last {} ms); owned cars' looks are no longer read", self.slow, SLOW_READ.as_millis(), took.as_millis()));
        true
    }

    /// Takes off what `v` wears in `category` and puts `recipe` on; false when it already wears it.
    fn swap(c: &mut dyn Calls, v: GameRef, had: u32, recipe: u32) -> bool {
        if had == recipe {
            return false;
        }
        if had != 0 {
            c.call(REMOVE, &veh_args(v, had));
        }
        if recipe != 0 {
            c.call(ADD, &veh_args(v, recipe));
        }
        true
    }

    /// A replica wears `recipe` (0: nothing) in `category`: what it wears there now comes off first.
    /// A replica not readable yet (just made) is tried again shortly.
    pub fn apply(&mut self, c: &mut dyn Calls, v: GameRef, category: u32, recipe: u32, now: Instant) {
        if self.wants.iter().any(|k| k.vehicle == v && k.category == category && k.want == recipe) {
            return;
        }
        self.wants.retain(|k| !(k.vehicle == v && k.category == category));
        let Some(had) = Self::wears(c, v, category) else {
            self.wants.push(Want { vehicle: v, category, want: recipe, had: NONE, due: now + CHECK_AFTER, tries: 0, unread: 1 });
            return;
        };
        if !Self::swap(c, v, had, recipe) {
            return;
        }
        self.asked += 1;
        self.wants.push(Want { vehicle: v, category, want: recipe, had, due: now + CHECK_AFTER, tries: 1, unread: 0 });
    }

    /// Changes waiting for a replica (for tests and the log).
    pub fn pending(&self) -> usize {
        self.wants.len()
    }

    /// Reads back the changes made two seconds ago; makes again those that did not take.
    pub fn tick(&mut self, c: &mut dyn Calls, now: Instant) {
        if self.wants.iter().all(|k| k.due > now) {
            return;
        }
        let due: Vec<Want> = self.wants.extract_if(.., |k| k.due <= now).collect();
        for mut k in due {
            let Some(is) = Self::wears(c, k.vehicle, k.category) else {
                k.unread += 1;
                if k.unread >= APPLY_UNREADABLE {
                    self.note(c, &format!("vimp: car look: category {:08X} on a replica stayed unreadable; {:08X} not put on", k.category, k.want));
                } else {
                    k.due = now + CHECK_AFTER;
                    self.wants.push(k);
                }
                continue;
            };
            k.unread = 0;
            if k.tries == 0 {
                // Readable at last: the first try.
                k.had = is;
                if Self::swap(c, k.vehicle, is, k.want) {
                    self.asked += 1;
                    k.tries = 1;
                    k.due = now + CHECK_AFTER;
                    self.wants.push(k);
                }
                continue;
            }
            if is == k.want {
                self.took += 1;
                let line = format!("vimp: car look: category {:08X}: {:08X} -> {:08X}: took (try {}; {} of {} changes took)", k.category, k.had, k.want, k.tries, self.took, self.asked);
                self.note(c, &line);
            } else if k.tries < APPLY_TRIES {
                Self::swap(c, k.vehicle, is, k.want);
                k.tries += 1;
                k.due = now + CHECK_AFTER;
                self.wants.push(k);
            } else {
                let line = format!("vimp: car look: category {:08X}: {:08X} -> {:08X}: wears {is:08X}, did not take after {} tries ({} of {} changes took)", k.category, k.had, k.want, k.tries, self.took, self.asked);
                self.note(c, &line);
            }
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

    /// Cars and the recipe each wears per category; a change applies at once (or never, `lazy`).
    #[derive(Default)]
    struct Fake {
        /// The category of each recipe, as the game keeps it.
        cats: HashMap<u32, u32>,
        /// Whether the category native answers for recipes (this build: -1 for every seed).
        knows_recipes: bool,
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
                CATEGORY if !self.knows_recipes => u64::from(NONE),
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

    const RED: u32 = 0x1111_0001;
    const BLUE: u32 = 0x1111_0002;
    const WHITE: u32 = 0x2222_0001;
    const LIVERY_A: u32 = 0x3333_0001;

    fn paint1() -> u32 {
        joaat("PAINT1_COLOUR")
    }
    fn paint2() -> u32 {
        joaat("PAINT2_COLOUR")
    }
    fn livery() -> u32 {
        joaat("LIVERY")
    }

    /// This build: the category native knows none of the seed recipes; paints and livery are
    /// recipes in the scripts' categories.
    fn fake() -> Fake {
        let mut f = Fake::default();
        f.cats.insert(RED, paint1());
        f.cats.insert(BLUE, paint1());
        f.cats.insert(WHITE, paint2());
        f.cats.insert(LIVERY_A, livery());
        f
    }

    /// The categories are the constants the game's scripts pass to the in-category native.
    #[test]
    fn categories_are_the_scripts_constants() {
        let want = [0xFDB5_08CBu32, 0x9685_3611, 0x5A3D_8325, 0xC22B_0BD3, 0x805D_8F10];
        let got: Vec<u32> = CATEGORIES.iter().map(|n| joaat(n)).collect();
        assert_eq!(got, want);
    }

    /// Five categories in sorted order, each read from `car` (0 where it wears nothing).
    fn all_cats(wears: &[(u32, u32)]) -> Vec<(u32, u32)> {
        let mut cats: Vec<u32> = CATEGORIES.iter().map(|n| joaat(n)).collect();
        cats.sort_unstable();
        cats.iter().map(|&c| (c, wears.iter().find(|w| w.0 == c).map_or(0, |w| w.1))).collect()
    }

    #[test]
    fn owner_reads_paint_and_livery_though_no_seed_is_known() {
        let mut f = fake();
        let car = [5, 6];
        f.cars.insert(car, HashMap::from([(paint1(), RED), (paint2(), WHITE), (livery(), LIVERY_A)]));
        let mut l = CarLooks::default();
        let t = Instant::now();
        let looks = all_cats(&[(paint1(), RED), (paint2(), WHITE), (livery(), LIVERY_A)]);
        assert_eq!(l.read(&mut f, car, t), Some(looks.clone()));
        assert!(f.logs[0].contains("5 categories, 5 from the game's scripts") && f.logs[0].contains("0 more from 20 known recipes (20 unknown"), "{:?}", f.logs);
        assert!(f.logs[1].contains(&format!("{:08X}={RED:08X}", paint1())), "{:?}", f.logs);
        let n = f.calls.len();
        assert_eq!(l.read(&mut f, car, t + Duration::from_secs(1)), Some(looks));
        assert_eq!(f.calls.len(), n, "cached");
        assert!(!f.calls.contains(&ADD) && !f.calls.contains(&REMOVE), "an owner only reads");
        // Another car in the same frame waits.
        f.cars.insert([7, 8], HashMap::new());
        assert_eq!(l.read(&mut f, [7, 8], t + Duration::from_millis(5)), None);
        assert_eq!(l.read(&mut f, [7, 8], t + Duration::from_millis(1100)), Some(all_cats(&[])));
        // A car the game cannot read is not sent.
        assert_eq!(l.read(&mut f, [9, 9], t + Duration::from_secs(5)), None);
    }

    #[test]
    fn seeds_the_game_knows_add_categories() {
        let mut f = fake();
        f.knows_recipes = true;
        f.cats.insert(joaat("GLOBAL_WINDOW_TINT_BLACKOUT"), 77);
        let car = [5, 6];
        f.cars.insert(car, HashMap::new());
        let mut l = CarLooks::default();
        let looks = l.read(&mut f, car, Instant::now()).unwrap();
        assert_eq!(looks.len(), 6);
        assert!(looks.contains(&(77, 0)));
    }

    #[test]
    fn only_slow_reads_in_a_row_stop_reading() {
        let mut f = fake();
        let car = [5, 6];
        f.cars.insert(car, HashMap::new());
        let mut l = CarLooks::default();
        let (slow, fast) = (SLOW_READ, Duration::from_micros(20));
        for _ in 0..5 {
            for _ in 1..SLOW_READS {
                assert!(!l.read_took(&mut f, slow));
            }
            assert!(!l.read_took(&mut f, fast), "a fast read in between: still reading");
        }
        assert!(l.read(&mut f, car, Instant::now()).is_some());
        for _ in 1..SLOW_READS {
            assert!(!l.read_took(&mut f, slow));
        }
        assert!(l.read_took(&mut f, slow));
        assert!(f.logs.last().unwrap().contains("in a row"), "{:?}", f.logs);
        assert_eq!(l.read(&mut f, car, Instant::now() + READ_EVERY), None, "stopped");
    }

    #[test]
    fn replica_swaps_and_reads_back() {
        let mut f = fake();
        let car = [1, 2];
        f.cars.insert(car, HashMap::from([(paint1(), BLUE)]));
        let mut l = CarLooks::default();
        let t = Instant::now();
        l.apply(&mut f, car, paint1(), RED, t);
        assert_eq!(f.cars[&car][&paint1()], RED);
        assert_eq!(f.calls.iter().filter(|&&h| h == REMOVE).count(), 1, "blue off first");
        l.apply(&mut f, car, paint1(), RED, t);
        assert_eq!(f.calls.iter().filter(|&&h| h == ADD).count(), 1, "already worn: nothing called");
        l.tick(&mut f, t + Duration::from_secs(3));
        assert!(f.logs.last().unwrap().contains("took (try 1; 1 of 1"), "{:?}", f.logs);
        assert_eq!(l.pending(), 0);
        // Off: none in that category (a livery taken off).
        f.cars.get_mut(&car).unwrap().insert(livery(), LIVERY_A);
        l.apply(&mut f, car, livery(), 0, t);
        assert_eq!(f.cars[&car].get(&livery()), None);
    }

    #[test]
    fn a_change_that_does_not_take_is_made_again_then_logged() {
        let mut f = fake();
        f.lazy = true;
        let car = [1, 2];
        f.cars.insert(car, HashMap::new());
        let mut l = CarLooks::default();
        let t = Instant::now();
        l.apply(&mut f, car, paint2(), WHITE, t);
        l.tick(&mut f, t + Duration::from_secs(1));
        assert!(f.logs.is_empty(), "not yet");
        for i in 1..=APPLY_TRIES {
            l.tick(&mut f, t + CHECK_AFTER * i);
        }
        assert_eq!(f.calls.iter().filter(|&&h| h == ADD).count(), APPLY_TRIES as usize, "made again each time");
        assert!(f.logs[0].contains(&format!("did not take after {APPLY_TRIES} tries (0 of 1")), "{:?}", f.logs);
        assert_eq!(l.pending(), 0);

        // It takes on the second try.
        let mut f = fake();
        f.lazy = true;
        f.cars.insert(car, HashMap::new());
        let mut l = CarLooks::default();
        l.apply(&mut f, car, paint2(), WHITE, t);
        f.lazy = false;
        l.tick(&mut f, t + CHECK_AFTER);
        assert_eq!(f.cars[&car][&paint2()], WHITE);
        l.tick(&mut f, t + CHECK_AFTER * 2);
        assert!(f.logs[0].contains("took (try 2"), "{:?}", f.logs);
    }

    #[test]
    fn a_replica_not_readable_yet_is_painted_once_it_is() {
        let mut f = fake();
        let car = [1, 2];
        let mut l = CarLooks::default();
        let t = Instant::now();
        l.apply(&mut f, car, paint1(), RED, t);
        assert!(!f.calls.contains(&ADD), "nothing to paint yet");
        assert_eq!(l.pending(), 1, "kept");
        // A newer wish replaces it.
        l.apply(&mut f, car, paint1(), BLUE, t);
        assert_eq!(l.pending(), 1);
        f.cars.insert(car, HashMap::from([(paint1(), RED)]));
        l.tick(&mut f, t + CHECK_AFTER);
        assert_eq!(f.cars[&car][&paint1()], BLUE);
        l.tick(&mut f, t + CHECK_AFTER * 2);
        assert!(f.logs[0].contains("took (try 1"), "{:?}", f.logs);
        // One that never becomes readable is left.
        l.apply(&mut f, [9, 9], livery(), LIVERY_A, t);
        for i in 1..=APPLY_UNREADABLE {
            l.tick(&mut f, t + CHECK_AFTER * i);
        }
        assert_eq!(l.pending(), 0);
        assert!(f.logs.last().unwrap().contains("stayed unreadable"), "{:?}", f.logs);
    }
}
