//! Gadget use: what the local player does with the gadget in hand (binoculars raised, flashlight
//! lit, the fishing rod's stages), read at most every [`READ_EVERY`], and the same shown on the
//! copies of other players. Addresses and evidence: docs/gadget-use.md.
//!
//! - Binoculars: raised is the ped's aim-raised read (`_0x4A3021953243129D`, true while the
//!   binoculars are at the eyes) or free aiming with them; sent as AIMING with the binoculars in
//!   hand and the camera's aim point, so a copy raises them with the aiming stance.
//! - Flashlight: lit is a flag of the weapon object in hand (read `_0x0EDAF24C4F42011D`, set
//!   `_0xF293FF178DF6CD4B`, both on GET_CURRENT_PED_WEAPON_ENTITY_INDEX(ped, 0)); the game sets
//!   it on its own peds. A copy's weapon object is new after each draw, so the light is set again
//!   whenever its handle changes.
//! - Rod (any item interaction): GET_ITEM_INTERACTION_STATE(ped) is the state of the ped's item
//!   interaction task (a name hash, 0 without one); _SET_ITEM_INTERACTION_STATE(ped, state, 0.25)
//!   moves a ped's running one there. It does nothing on a ped without the task, and vimp knows no
//!   way yet to start the rod's on a copy: the state is applied only when the copy runs one.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use vimp_client::GameRef;

use crate::gadget::{BINOCULARS, FLASHLIGHT, ROD};

/// The local player's gadget use is read at most this often.
pub const READ_EVERY: Duration = Duration::from_millis(100);
/// A copy's gadget use is checked (its weapon object, its item task) this often.
pub const APPLY_EVERY: Duration = Duration::from_millis(250);
/// A copy's item state that cannot be applied is tried this long, then left until it changes.
pub const ITEM_TRY: Duration = Duration::from_secs(5);

/// Natives (hash; cells). Raised: (ped 2) -> bool.
pub const IS_AIM_RAISED: u64 = 0x4A30_2195_3243_129D;
/// GET_CURRENT_PED_WEAPON_ENTITY_INDEX: (ped 2, 0) -> weapon object (2).
pub const WEAPON_ENTITY: u64 = 0x650F_4A03_C4C6_F56C;
/// Flashlight lit: (object 2) -> bool.
pub const IS_LIGHT_ON: u64 = 0x0EDA_F24C_4F42_011D;
/// Flashlight on or off: (object 2, bool).
pub const SET_LIGHT: u64 = 0xF293_FF17_8DF6_CD4B;
/// GET_ITEM_INTERACTION_STATE: (ped 2) -> state hash.
pub const ITEM_STATE: u64 = 0x390A_1492_955C_235D;
/// GET_ITEM_INTERACTION_ITEM_ID: (ped 2, 1) -> item (logged with a change).
pub const ITEM_ID: u64 = 0x442F_F77C_7FBB_DA3B;
/// IS_PED_RUNNING_TASK_ITEM_INTERACTION: (ped 2, 0) -> bool.
pub const ITEM_RUNNING: u64 = 0x0742_F412_1381_B7F0;
/// _SET_ITEM_INTERACTION_STATE: (ped 2, state, blend f32) -> nothing.
pub const SET_ITEM_STATE: u64 = 0xCAC6_6A34_4CAC_8F2A;
/// The blend the game's own calls pass (0.25).
pub const ITEM_BLEND: f32 = 0.25;

/// The local player's gadget use as last read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Use {
    /// Binoculars at the eyes.
    pub raised: bool,
    /// Flashlight lit.
    pub light: bool,
    /// Item-interaction state (0: none).
    pub item_state: u32,
}

/// The local reads, throttled, and the change log.
#[derive(Debug, Default)]
pub struct Local {
    read_at: Option<Instant>,
    pub now: Use,
    weapon: u32,
}

impl Local {
    /// Whether a read is due (at most every [`READ_EVERY`]).
    pub fn due(&self, now: Instant) -> bool {
        self.read_at.is_none_or(|t| now.duration_since(t) >= READ_EVERY)
    }

    /// A new read: the log line to write when it differs from the last.
    pub fn update(&mut self, now: Instant, weapon: u32, u: Use, item: u32) -> Option<String> {
        self.read_at = Some(now);
        let was = (self.weapon, self.now);
        self.weapon = weapon;
        self.now = u;
        if was == (weapon, u) || (was.1 == u && !matters(was.0) && !matters(weapon)) {
            return None;
        }
        Some(describe("you", weapon, u, item))
    }
}

/// A weapon whose use is read.
fn matters(weapon: u32) -> bool {
    matches!(weapon, ROD | BINOCULARS | FLASHLIGHT)
}

/// One line for the log: whose, the gadget, and what it does.
pub fn describe(who: &str, weapon: u32, u: Use, item: u32) -> String {
    let what = match weapon {
        BINOCULARS => "binoculars",
        FLASHLIGHT => "flashlight",
        ROD => "fishing rod",
        _ => "weapon",
    };
    let mut parts = Vec::new();
    if weapon == BINOCULARS {
        parts.push(if u.raised { "raised" } else { "lowered" }.to_string());
    }
    if weapon == FLASHLIGHT {
        parts.push(if u.light { "lit" } else { "dark" }.to_string());
    }
    parts.push(if u.item_state == 0 { "no item interaction".to_string() } else { format!("item state {:#010x} (item {item:#010x})", u.item_state) });
    format!("vimp: gadget use: {who} {what} {weapon:#010x}: {}", parts.join(", "))
}

/// What a copy is to show, and what was applied to it.
#[derive(Debug, Clone, Copy)]
pub struct Copy {
    pub weapon: u32,
    pub light: bool,
    pub item_state: u32,
    /// The weapon object the light was last set on (and to what).
    pub lit_on: Option<(GameRef, bool)>,
    /// The item state applied (0 none), and since when the wanted one waits.
    pub item_applied: u32,
    pub item_since: Instant,
    pub item_told: bool,
    /// The game turned a light vimp set back (logged once).
    pub drift_told: bool,
    pub checked: Option<Instant>,
}

impl Copy {
    pub fn new(weapon: u32, light: bool, item_state: u32, now: Instant) -> Self {
        Self { weapon, light, item_state, lit_on: None, item_applied: 0, item_since: now, item_told: false, drift_told: false, checked: None }
    }

    /// A new wish from its player: what changed is applied again.
    pub fn want(&mut self, weapon: u32, light: bool, item_state: u32, now: Instant) {
        if weapon != self.weapon {
            self.lit_on = None;
        }
        if item_state != self.item_state {
            self.item_since = now;
            self.item_told = false;
        }
        self.weapon = weapon;
        self.light = light;
        self.item_state = item_state;
        self.checked = None;
    }

    pub fn due(&self, now: Instant) -> bool {
        self.checked.is_none_or(|t| now.duration_since(t) >= APPLY_EVERY)
    }

    /// The light to set on `object` (the weapon object in the copy's hand now), if any: on when
    /// its player's is lit and not yet set on this object; off once when it goes dark.
    pub fn light_to_set(&self, object: GameRef) -> Option<bool> {
        if self.weapon != FLASHLIGHT || object == [0, 0] {
            return None;
        }
        match self.lit_on {
            Some((o, on)) if o == object && on == self.light => None,
            None if !self.light => None,
            _ => Some(self.light),
        }
    }

    /// The light set on `object` already (as wished) but read otherwise (`reads`): set again.
    pub fn drifted(&self, object: GameRef, reads: Option<bool>) -> bool {
        self.weapon == FLASHLIGHT && self.lit_on == Some((object, self.light)) && reads.is_some_and(|r| r != self.light)
    }

    /// Whether the item state is still to be applied (and may be tried now).
    pub fn item_pending(&self, now: Instant) -> bool {
        self.item_state != 0 && self.item_state != self.item_applied && now.duration_since(self.item_since) < ITEM_TRY
    }
}

/// The copies' gadget use, by copy.
pub type Copies = HashMap<GameRef, Copy>;

/// The cells of _SET_ITEM_INTERACTION_STATE(ped, state, 0.25).
pub fn set_item_args(ped: GameRef, state: u32) -> [u64; 4] {
    [ped[0], ped[1], u64::from(state), u64::from(ITEM_BLEND.to_bits())]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_reads_are_throttled_and_logged_on_change() {
        let t0 = Instant::now();
        let mut l = Local::default();
        assert!(l.due(t0));
        let raised = Use { raised: true, ..Use::default() };
        let line = l.update(t0, BINOCULARS, raised, 0).expect("a change");
        assert!(line.contains("binoculars") && line.contains("raised"), "{line}");
        assert!(!l.due(t0 + Duration::from_millis(50)), "at most every 100 ms");
        assert!(l.due(t0 + READ_EVERY));
        assert!(l.update(t0 + READ_EVERY, BINOCULARS, raised, 0).is_none(), "same: no line");
        let line = l.update(t0 + READ_EVERY * 2, BINOCULARS, Use::default(), 0).unwrap();
        assert!(line.contains("lowered"), "{line}");
        // A gun in hand changes nothing to say.
        assert!(l.update(t0 + READ_EVERY * 3, 0x1B06_D571, Use::default(), 0).is_some(), "the binoculars put away");
        assert!(l.update(t0 + READ_EVERY * 4, 0x2BE6_766B, Use::default(), 0).is_none(), "gun to gun");
        let fishing = Use { item_state: 0x45F9_C754, ..Use::default() };
        let line = l.update(t0 + READ_EVERY * 5, ROD, fishing, 0x1234).unwrap();
        assert!(line.contains("0x45f9c754") && line.contains("fishing rod"), "{line}");
    }

    #[test]
    fn a_copys_light_is_set_on_each_new_weapon_object() {
        let now = Instant::now();
        let mut c = Copy::new(FLASHLIGHT, true, 0, now);
        assert_eq!(c.light_to_set([0, 0]), None, "no object yet (still drawing)");
        assert_eq!(c.light_to_set([5, 1]), Some(true));
        c.lit_on = Some(([5, 1], true));
        assert_eq!(c.light_to_set([5, 1]), None, "set already");
        assert_eq!(c.light_to_set([6, 1]), Some(true), "a new object after a draw: set again");
        c.lit_on = Some(([6, 1], true));
        c.want(FLASHLIGHT, false, 0, now);
        assert_eq!(c.light_to_set([6, 1]), Some(false), "turned off once");
        c.lit_on = Some(([6, 1], false));
        assert_eq!(c.light_to_set([6, 1]), None);
        let dark = Copy::new(FLASHLIGHT, false, 0, now);
        assert_eq!(dark.light_to_set([7, 1]), None, "never lit: nothing to turn off");
        c.want(FLASHLIGHT, true, 0, now);
        c.lit_on = Some(([6, 1], true));
        assert!(c.drifted([6, 1], Some(false)), "turned back by the game: set again");
        assert!(!c.drifted([6, 1], Some(true)) && !c.drifted([6, 1], None), "as wished, or unread");
        assert!(!c.drifted([8, 1], Some(false)), "another object: a first set, not a drift");
        let other = Copy::new(BINOCULARS, true, 0, now);
        assert_eq!(other.light_to_set([7, 1]), None, "only the flashlight has a light");
    }

    #[test]
    fn a_copys_item_state_waits_a_while_then_rests() {
        let t0 = Instant::now();
        let mut c = Copy::new(ROD, false, 0, t0);
        assert!(!c.item_pending(t0), "no state wanted");
        c.want(ROD, false, 0x4C21_7567, t0);
        assert!(c.item_pending(t0 + Duration::from_secs(1)));
        assert!(!c.item_pending(t0 + ITEM_TRY), "given up until it changes");
        c.want(ROD, false, 0x45F9_C754, t0 + ITEM_TRY);
        assert!(c.item_pending(t0 + ITEM_TRY));
        c.item_applied = 0x45F9_C754;
        assert!(!c.item_pending(t0 + ITEM_TRY), "applied");
    }

    #[test]
    fn set_item_state_cells() {
        let a = set_item_args([0x11, 0x22], 0x45F9_C754);
        assert_eq!(a, [0x11, 0x22, 0x45F9_C754, 0x3E80_0000], "0.25 (0x3E800000)");
    }
}
