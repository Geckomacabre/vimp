//! Gadgets on other players' copies: the fishing rod, binoculars and flashlight.
//!
//! A copy is given its player's gadget for real, as a weapon (see `give_args` in `game`): asked
//! with no ammo count, as the title's scripts give these to their own peds, the game puts it in
//! the copy's inventory and hand with its grip and hold animations. This module is the fallback
//! when that give fails (larp cannot give, the give could not start, or the game refused the
//! gadget): the copy's guns are put away and the gadget's model is made as an object and
//! attached to its right hand, as the title's scripts attach a hand prop: the PH_R_Hand bone
//! (tag 7966), no offset, no rotation. At most one prop per copy; it goes when the held weapon
//! changes, when the copy is removed or gone, and when vimp unloads.
//!
//! The objects come from vimp's spawn queue (the title's own object wrapper, which streams the
//! model itself). Model keys: the 64-bit model key, else the name's joaat (the asset index's
//! hash), whichever IS_MODEL_VALID accepts first; should the game still refuse it, the other once.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use vimp_client::{GameRef, Ticket};
use vimp_proto::model::{joaat, model_key};

/// The gadgets (held weapon hashes).
pub const ROD: u32 = 0xCCCA_787D;
pub const BINOCULARS: u32 = 0xA120_AF7B;
pub const FLASHLIGHT: u32 = 0xEBA4_BBDE;

/// The hand bones by tag: PH_R_Hand (the prop point the scripts attach hand items to), then
/// SKEL_R_Hand should a ped lack it.
pub const PH_R_HAND: u64 = 7966;
pub const SKEL_R_HAND: u64 = 0x590E;

/// Copies with a prop at most (one each).
const MAX_PROPS: usize = 64;
/// Live props are checked this often: a copy gone without being removed takes its prop along.
const CHECK_EVERY: Duration = Duration::from_secs(1);

/// Whether `weapon` is one of the gadgets (no ammo; a prop when the give fails).
pub fn is_gadget(weapon: u32) -> bool {
    prop_name(weapon).is_some()
}

/// The prop model's name for a gadget.
pub fn prop_name(weapon: u32) -> Option<&'static str> {
    match weapon {
        // The whole rod (cork grip, blank, guides): the plain drawable showed only a short black stub (2026-12-09).
        ROD => Some("w_sports_fishingrod_01_rod_01"),
        BINOCULARS => Some("w_kit_binoculars_01"),
        FLASHLIGHT => Some("w_kit_torch_01"),
        _ => None,
    }
}

/// The model keys tried for a gadget's prop, in order.
pub fn prop_models(weapon: u32) -> Option<[u64; 2]> {
    prop_name(weapon).map(|n| [model_key(n), u64::from(joaat(n))])
}

const KEY_NAMES: [&str; 2] = ["model key", "joaat"];

/// The first of `models` from `from` on that the game does not call invalid (unknown counts as
/// worth a try).
fn first_valid(g: &mut dyn PropGame, models: &[u64; 2], from: usize) -> Option<usize> {
    (from..models.len()).find(|&i| g.valid(models[i]) != Some(false))
}

/// ATTACH_ENTITY_TO_ENTITY's 14 cells as the scripts pass them for a hand prop: the object (2),
/// the ped (2), the bone index, the offset and the rotation (a Vector3 each, 2 cells, zero), then
/// 0, 0, 0, 0 and rotation order 2.
pub fn attach_args(obj: GameRef, ped: GameRef, bone: u64) -> [u64; 14] {
    attach_args_rot(obj, ped, bone, [0.0; 3])
}

/// As [`attach_args`], turned `rot_x` degrees about X (a Vector3 is 2 cells: x and y in the first).
/// The rod hung tip down with no turn (2026-12-09): it is turned 180.
pub fn attach_args_rot(obj: GameRef, ped: GameRef, bone: u64, rot: [f32; 3]) -> [u64; 14] {
    // The native takes radians (the scripts pass 1.5708 for a quarter turn); `rot` is degrees.
    let r = rot.map(f32::to_radians);
    let xy = u64::from(r[0].to_bits()) | (u64::from(r[1].to_bits()) << 32);
    [obj[0], obj[1], ped[0], ped[1], bone, 0, 0, xy, u64::from(r[2].to_bits()), 0, 0, 0, 0, 2]
}

/// The rod's turn in the hand (degrees x y z), from vimp.ini `rod_rot` (default 180 0 0, sent as radians: with no
/// turn, and with 180 about X, it hung tip down, 2026-12-09).
pub static ROD_ROT: std::sync::Mutex<[f32; 3]> = std::sync::Mutex::new([180.0, 0.0, 0.0]);

/// The turn for a gadget's prop.
pub fn rot_for(weapon: u32) -> [f32; 3] {
    if weapon == ROD { ROD_ROT.lock().map(|r| *r).unwrap_or([0.0; 3]) } else { [0.0; 3] }
}


/// SET_ENTITY_COLLISION(obj, 0, 0, 0): the scripts turn a prop's collision off before they attach it.
pub fn collision_off_args(obj: GameRef) -> [u64; 5] {
    [obj[0], obj[1], 0, 0, 0]
}

/// What the props need from the game.
pub trait PropGame {
    fn exists(&mut self, e: GameRef) -> bool;
    /// IS_MODEL_VALID(model); None: not known.
    fn valid(&mut self, model: u64) -> Option<bool>;
    /// Asks for an object of `model` at the ped.
    fn make(&mut self, model: u64, at: GameRef) -> Ticket;
    /// None while it is being made; the object, or why there is none.
    fn made(&mut self, t: Ticket) -> Option<Result<GameRef, String>>;
    /// Attached to the ped's right hand: the bone index used.
    fn attach(&mut self, obj: GameRef, ped: GameRef, weapon: u32) -> Result<i64, String>;
    fn remove(&mut self, obj: GameRef);
    fn log(&mut self, line: &str);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Asked for with the model key at index `model`.
    Making { ticket: Ticket, model: usize },
    On(GameRef),
}

#[derive(Debug, Clone, Copy)]
struct Prop {
    weapon: u32,
    state: State,
}

/// Each copy's gadget prop, and requests whose copy no longer wants them (deleted when made).
#[derive(Default)]
pub struct GadgetProps {
    props: HashMap<GameRef, Prop>,
    orphans: Vec<Ticket>,
    checked: Option<Instant>,
}

fn what(weapon: u32) -> &'static str {
    prop_name(weapon).unwrap_or("gadget")
}

impl GadgetProps {
    /// The copy's held weapon changed: its prop follows (made for a gadget, removed otherwise).
    /// True when `weapon` is a gadget.
    pub fn set(&mut self, g: &mut dyn PropGame, ped: GameRef, weapon: u32) -> bool {
        let models = prop_models(weapon);
        if self.props.get(&ped).is_some_and(|p| p.weapon == weapon) {
            return models.is_some();
        }
        self.drop_ped(g, ped, "its player holds something else");
        let Some(models) = models else { return false };
        if self.props.len() >= MAX_PROPS {
            g.log(&format!("vimp: gadget: no {} prop for a player's copy: {MAX_PROPS} copies have one already", what(weapon)));
            return true;
        }
        let Some(i) = first_valid(g, &models, 0) else {
            g.log(&format!(
                "vimp: gadget: the {} prop for a player's copy failed: no valid model ({:#x}, {:#x})",
                what(weapon),
                models[0],
                models[1]
            ));
            return true;
        };
        let ticket = g.make(models[i], ped);
        self.props.insert(ped, Prop { weapon, state: State::Making { ticket, model: i } });
        g.log(&format!("vimp: gadget: making the {} prop ({:#x}, the {}) for a player's copy holding {weapon:#010x}", what(weapon), models[i], KEY_NAMES[i]));
        true
    }

    /// The copy's prop goes (removed, or its request deleted once it is made).
    pub fn drop_ped(&mut self, g: &mut dyn PropGame, ped: GameRef, why: &str) {
        let Some(p) = self.props.remove(&ped) else { return };
        match p.state {
            State::On(obj) => {
                g.remove(obj);
                g.log(&format!("vimp: gadget: the {} prop removed from a player's copy ({why})", what(p.weapon)));
            }
            State::Making { ticket, .. } => self.orphans.push(ticket),
        }
    }

    /// Requests that ended are attached (or retried, or given up), orphans deleted, and live
    /// props whose copy is gone removed.
    pub fn pump(&mut self, g: &mut dyn PropGame, now: Instant) {
        self.orphans.retain(|&t| match g.made(t) {
            None => true,
            Some(Ok(obj)) => {
                g.remove(obj);
                g.log("vimp: gadget: a prop made after its copy stopped holding the gadget, removed");
                false
            }
            Some(Err(_)) => false,
        });
        let making: Vec<(GameRef, Prop, Ticket, usize)> = self
            .props
            .iter()
            .filter_map(|(ped, p)| match p.state {
                State::Making { ticket, model } => Some((*ped, *p, ticket, model)),
                State::On(_) => None,
            })
            .collect();
        for (ped, p, ticket, model) in making {
            let Some(r) = g.made(ticket) else { continue };
            let name = what(p.weapon);
            match r {
                Err(why) => {
                    let models = prop_models(p.weapon).unwrap_or([0; 2]);
                    let next = if g.exists(ped) { first_valid(g, &models, model + 1) } else { None };
                    match next {
                        Some(next) => {
                            let key = models[next];
                            g.log(&format!("vimp: gadget: the {name} prop failed with the {} {:#x} ({why}); trying the {} {key:#x}", KEY_NAMES[model], models[model], KEY_NAMES[next]));
                            let ticket = g.make(key, ped);
                            self.props.insert(ped, Prop { weapon: p.weapon, state: State::Making { ticket, model: next } });
                        }
                        _ => {
                            self.props.remove(&ped);
                            g.log(&format!("vimp: gadget: the {name} prop for a player's copy failed: {why}"));
                        }
                    }
                }
                Ok(obj) => {
                    if !g.exists(ped) {
                        self.props.remove(&ped);
                        g.remove(obj);
                        g.log(&format!("vimp: gadget: the {name} prop was made but the copy is gone: removed"));
                        continue;
                    }
                    match g.attach(obj, ped, p.weapon) {
                        Ok(bone) => {
                            self.props.insert(ped, Prop { weapon: p.weapon, state: State::On(obj) });
                            g.log(&format!("vimp: gadget: the {name} prop made and attached to a player's copy's right hand (bone index {bone})"));
                        }
                        Err(why) => {
                            self.props.remove(&ped);
                            g.remove(obj);
                            g.log(&format!("vimp: gadget: the {name} prop was made but not attached ({why}): removed"));
                        }
                    }
                }
            }
        }
        if self.checked.is_some_and(|t| now.duration_since(t) < CHECK_EVERY) {
            return;
        }
        self.checked = Some(now);
        let live: Vec<(GameRef, GameRef, u32)> = self
            .props
            .iter()
            .filter_map(|(ped, p)| if let State::On(obj) = p.state { Some((*ped, obj, p.weapon)) } else { None })
            .collect();
        for (ped, obj, weapon) in live {
            if !g.exists(ped) {
                self.drop_ped(g, ped, "the copy is gone");
            } else if !g.exists(obj) {
                self.props.remove(&ped);
                g.log(&format!("vimp: gadget: the {} prop on a player's copy is gone (the game removed it)", what(weapon)));
            }
        }
    }

    /// Every prop removed (vimp unloading); requests made by now deleted too.
    pub fn clear(&mut self, g: &mut dyn PropGame) {
        let peds: Vec<GameRef> = self.props.keys().copied().collect();
        for ped in peds {
            self.drop_ped(g, ped, "vimp unloading");
        }
        self.pump(g, Instant::now());
        if !self.orphans.is_empty() {
            g.log(&format!("vimp: gadget: {} prop requests still running at unload", self.orphans.len()));
            self.orphans.clear();
        }
    }

    /// Copies with a prop or one being made.
    pub fn len(&self) -> usize {
        self.props.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A game whose requests end when told.
    #[derive(Default)]
    struct Fake {
        next: Ticket,
        asked: Vec<(Ticket, u64)>,
        done: HashMap<Ticket, Result<GameRef, String>>,
        live: std::collections::HashSet<GameRef>,
        invalid: std::collections::HashSet<u64>,
        attached: Vec<(GameRef, GameRef)>,
        removed: Vec<GameRef>,
        lines: Vec<String>,
    }

    impl PropGame for Fake {
        fn exists(&mut self, e: GameRef) -> bool {
            self.live.contains(&e)
        }
        fn valid(&mut self, model: u64) -> Option<bool> {
            Some(!self.invalid.contains(&model))
        }
        fn make(&mut self, model: u64, _at: GameRef) -> Ticket {
            self.next += 1;
            self.asked.push((self.next, model));
            self.next
        }
        fn made(&mut self, t: Ticket) -> Option<Result<GameRef, String>> {
            let r = self.done.remove(&t)?;
            if let Ok(o) = r {
                self.live.insert(o);
            }
            Some(r)
        }
        fn attach(&mut self, obj: GameRef, ped: GameRef, _weapon: u32) -> Result<i64, String> {
            self.attached.push((obj, ped));
            Ok(42)
        }
        fn remove(&mut self, obj: GameRef) {
            self.live.remove(&obj);
            self.removed.push(obj);
        }
        fn log(&mut self, line: &str) {
            self.lines.push(line.to_string());
        }
    }

    const PED: GameRef = [1, 2];

    #[test]
    fn models_and_layouts() {
        assert_eq!(prop_name(ROD), Some("w_sports_fishingrod_01_rod_01"));
        assert_eq!(prop_name(BINOCULARS), Some("w_kit_binoculars_01"));
        assert_eq!(prop_name(FLASHLIGHT), Some("w_kit_torch_01"));
        assert_eq!(prop_name(0x241C_85A2), None, "a gun is not a gadget");
        assert!(is_gadget(ROD) && is_gadget(BINOCULARS) && is_gadget(FLASHLIGHT));
        assert!(!is_gadget(0x241C_85A2) && !is_gadget(0), "guns and nothing are not gadgets");
        let m = prop_models(ROD).unwrap();
        assert_eq!(m[0], model_key("w_sports_fishingrod_01_rod_01"));
        assert_eq!(m[1], 0x4474_06AA, "the asset index's joaat");
        assert_eq!(prop_models(BINOCULARS).unwrap()[1], 0x3B7B_B91B);
        let a = attach_args([3, 4], [5, 6], 9);
        assert_eq!(a.len(), 14);
        assert_eq!(&a[..5], &[3, 4, 5, 6, 9], "object, ped, bone");
        assert_eq!(&a[5..9], &[0; 4], "no offset, no rotation");
        assert_eq!(&a[9..], &[0, 0, 0, 0, 2]);
        assert_eq!(collision_off_args([3, 4]), [3, 4, 0, 0, 0]);
        // The bone tags: the hash the title's skeletons use for these names.
        let tag = |n: &str| {
            let mut h: u32 = 0;
            for b in n.to_ascii_uppercase().bytes() {
                h = (h << 4).wrapping_add(u32::from(b));
                let x = h & 0xF000_0000;
                if x != 0 {
                    h ^= x >> 24;
                }
                h &= !x;
            }
            u64::from(h % 0xFE8F + 0x170)
        };
        assert_eq!(tag("PH_R_Hand"), PH_R_HAND);
        assert_eq!(tag("SKEL_R_Hand"), SKEL_R_HAND);
    }

    #[test]
    fn a_prop_is_made_attached_and_removed() {
        let mut g = Fake::default();
        g.live.insert(PED);
        let mut p = GadgetProps::default();
        assert!(!p.set(&mut g, PED, 0x241C_85A2), "a gun: no prop");
        assert!(g.asked.is_empty());
        assert!(p.set(&mut g, PED, ROD));
        assert!(p.set(&mut g, PED, ROD), "the same gadget again asks nothing more");
        assert_eq!(g.asked.len(), 1);
        g.done.insert(1, Ok([9, 9]));
        p.pump(&mut g, Instant::now());
        assert_eq!(g.attached, vec![([9, 9], PED)]);
        assert!(g.lines.iter().any(|l| l.contains("attached") && l.contains("bone index 42")));
        // A gun again: the prop goes.
        assert!(!p.set(&mut g, PED, 0x241C_85A2));
        assert_eq!(g.removed, vec![[9, 9]]);
        assert_eq!(p.len(), 0);
    }

    #[test]
    fn a_change_while_making_deletes_the_late_prop() {
        let mut g = Fake::default();
        g.live.insert(PED);
        let mut p = GadgetProps::default();
        p.set(&mut g, PED, ROD);
        p.set(&mut g, PED, BINOCULARS);
        assert_eq!(g.asked.len(), 2, "one request each");
        assert_eq!(p.orphans, vec![1]);
        g.done.insert(1, Ok([7, 7]));
        g.done.insert(2, Ok([8, 8]));
        p.pump(&mut g, Instant::now());
        assert_eq!(g.removed, vec![[7, 7]], "the rod made late is removed");
        assert_eq!(g.attached, vec![([8, 8], PED)], "only the binoculars are attached");
        assert!(p.orphans.is_empty());
        assert_eq!(p.len(), 1, "one prop per copy");
    }

    #[test]
    fn a_refused_model_key_is_tried_as_joaat_once() {
        let mut g = Fake::default();
        g.live.insert(PED);
        let mut p = GadgetProps::default();
        p.set(&mut g, PED, FLASHLIGHT);
        g.done.insert(1, Err("refused".into()));
        p.pump(&mut g, Instant::now());
        assert_eq!(g.asked[1].1, u64::from(joaat("w_kit_torch_01")));
        g.done.insert(2, Err("refused".into()));
        p.pump(&mut g, Instant::now());
        assert_eq!(g.asked.len(), 2, "not a third time");
        assert_eq!(p.len(), 0);
        assert!(g.lines.last().unwrap().contains("failed: refused"));
    }

    #[test]
    fn the_first_valid_model_is_used() {
        let mut g = Fake::default();
        g.live.insert(PED);
        let m = prop_models(BINOCULARS).unwrap();
        g.invalid.insert(m[0]);
        let mut p = GadgetProps::default();
        p.set(&mut g, PED, BINOCULARS);
        assert_eq!(g.asked, vec![(1, m[1])], "the model key invalid: joaat");
        assert!(g.lines[0].contains("the joaat"));
        // Refused anyway: nothing valid is left, so no third try.
        g.done.insert(1, Err("refused".into()));
        p.pump(&mut g, Instant::now());
        assert_eq!(g.asked.len(), 1);
        assert_eq!(p.len(), 0);
        g.invalid.insert(m[1]);
        assert!(p.set(&mut g, PED, BINOCULARS), "still a gadget");
        assert_eq!(g.asked.len(), 1, "neither valid: nothing asked");
        assert!(g.lines.last().unwrap().contains("no valid model"));
    }

    #[test]
    fn a_gone_copy_takes_its_prop_and_unload_clears() {
        let mut g = Fake::default();
        g.live.insert(PED);
        g.live.insert([3, 3]);
        let mut p = GadgetProps::default();
        p.set(&mut g, PED, ROD);
        p.set(&mut g, [3, 3], BINOCULARS);
        g.done.insert(1, Ok([9, 9]));
        g.done.insert(2, Ok([8, 8]));
        let t0 = Instant::now();
        p.pump(&mut g, t0);
        g.live.remove(&PED);
        p.pump(&mut g, t0 + CHECK_EVERY);
        assert_eq!(g.removed, vec![[9, 9]], "the gone copy's prop is removed");
        // A request still running at unload, another made by then.
        p.set(&mut g, [3, 3], ROD);
        p.set(&mut g, [4, 4], ROD);
        g.done.insert(3, Ok([6, 6]));
        p.clear(&mut g);
        assert!(g.removed.contains(&[8, 8]) && g.removed.contains(&[6, 6]));
        assert_eq!(p.len(), 0);
        assert!(p.orphans.is_empty());
        assert!(g.lines.last().unwrap().contains("1 prop requests still running"));
    }

    #[test]
    fn a_copy_gone_before_its_prop_is_made() {
        let mut g = Fake::default();
        let mut p = GadgetProps::default();
        p.set(&mut g, PED, ROD);
        g.done.insert(1, Ok([9, 9]));
        p.pump(&mut g, Instant::now());
        assert!(g.attached.is_empty());
        assert_eq!(g.removed, vec![[9, 9]]);
        assert_eq!(p.len(), 0);
    }
}
