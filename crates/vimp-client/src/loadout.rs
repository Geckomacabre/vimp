//! Loadout sync (`share_loadout`): other players' copies carry the weapons their players carry.
//!
//! - Each client reads the weapons its player carries (`Game::carried_weapons`) every
//!   `interval_ms` and sends them (`ClientMsg::Loadout`, reliable) when the set changed; the
//!   server keeps the last one for late joiners and passes it on.
//! - A copy is given every weapon of its player's loadout, none put in its hand
//!   (`Game::stow_weapons`): stowed weapons show on the body (a bag's body, holsters). The weapon in
//!   hand stays the one its player holds (`PlayerState::weapon`, combat sync).
//! - A copy is given the loadout when it arrives or changes, and again when it is made anew.

use vimp_proto::MAX_LOADOUT;

use crate::game::{Game, GameRef};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadoutConfig {
    /// Send this player's weapons and give others' copies theirs (`share_loadout` in vimp.ini).
    pub enabled: bool,
    /// How often the carried weapons are read (ms).
    pub interval_ms: u64,
}

impl Default for LoadoutConfig {
    fn default() -> Self {
        Self { enabled: true, interval_ms: 2000 }
    }
}

/// A loadout as compared and sent: sorted, without repeats or zeros, capped.
pub fn canonical(weapons: &[u32]) -> Vec<u32> {
    let mut v: Vec<u32> = weapons.iter().copied().filter(|&w| w != 0).collect();
    v.sort_unstable();
    v.dedup();
    v.truncate(MAX_LOADOUT);
    v
}

/// The local player's side: what was sent, and when to read next.
#[derive(Debug, Default)]
pub struct LoadoutSender {
    sent: Option<Vec<u32>>,
    next_ms: u64,
}

impl LoadoutSender {
    /// The loadout to send now, if it is time and it changed.
    pub fn poll(&mut self, g: &mut dyn Game, cfg: &LoadoutConfig, ped: GameRef, now_ms: u64) -> Option<Vec<u32>> {
        if !cfg.enabled || now_ms < self.next_ms {
            return None;
        }
        self.next_ms = now_ms + cfg.interval_ms.max(250);
        let v = canonical(&g.carried_weapons(ped)?);
        if self.sent.as_ref() == Some(&v) {
            return None;
        }
        self.sent = Some(v.clone());
        Some(v)
    }

    /// A new session: the loadout is sent again.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// What giving a loadout to a copy started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stowed {
    /// Gives started (asynchronous; each logged by the game when it ends).
    pub given: usize,
    /// Weapons the copy already had.
    pub had: usize,
    /// Gives refused at once.
    pub failed: usize,
}

/// A remote player's loadout, numbered so a copy is given it once per loadout.
#[derive(Debug, Clone, Default)]
pub struct RemoteLoadout {
    pub weapons: Vec<u32>,
    pub generation: u32,
    /// The copy given it (entity, generation).
    pub applied: Option<(GameRef, u32)>,
}

impl RemoteLoadout {
    /// A loadout arrived: kept (and to be given) if it is another one.
    pub fn set(&mut self, weapons: &[u32]) -> bool {
        let v = canonical(weapons);
        if self.generation > 0 && v == self.weapons {
            return false;
        }
        self.weapons = v;
        self.generation += 1;
        true
    }

    /// Gives `copy` this loadout if it does not have it yet: what was started.
    pub fn stow(&mut self, g: &mut dyn Game, cfg: &LoadoutConfig, copy: GameRef) -> Option<Stowed> {
        if !cfg.enabled || self.generation == 0 || self.applied == Some((copy, self.generation)) {
            return None;
        }
        self.applied = Some((copy, self.generation));
        Some(g.stow_weapons(copy, &self.weapons))
    }

    /// The copy is gone (or remade): the next one is given the loadout again.
    pub fn forget_copy(&mut self) {
        self.applied = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stub::StubGame;

    #[test]
    fn sent_on_change_as_a_set() {
        let mut g = StubGame::new(5, [0.0; 3]);
        let me = g.player.unwrap();
        let cfg = LoadoutConfig::default();
        let mut s = LoadoutSender::default();
        assert_eq!(s.poll(&mut g, &cfg, me, 0), Some(vec![]), "carrying nothing is a loadout");
        g.entities.get_mut(&me).unwrap().carried = vec![30, 10, 20, 10, 0];
        assert_eq!(s.poll(&mut g, &cfg, me, 1000), None, "not before the interval");
        assert_eq!(s.poll(&mut g, &cfg, me, 2000), Some(vec![10, 20, 30]), "sorted, no repeats, no zero");
        g.entities.get_mut(&me).unwrap().carried = vec![20, 30, 10];
        assert_eq!(s.poll(&mut g, &cfg, me, 4000), None, "the same set in another order");
        g.entities.get_mut(&me).unwrap().carried = vec![20];
        assert_eq!(s.poll(&mut g, &cfg, me, 6000), Some(vec![20]), "one put down");
        assert_eq!(s.poll(&mut g, &cfg, [9, 9], 8000), None, "unreadable: nothing sent");
        let off = LoadoutConfig { enabled: false, ..cfg };
        g.entities.get_mut(&me).unwrap().carried = vec![40];
        assert_eq!(s.poll(&mut g, &off, me, 10_000), None, "share_loadout = 0");
        s.reset();
        assert_eq!(s.poll(&mut g, &cfg, me, 10_000), Some(vec![40]), "sent again in a new session");
    }

    #[test]
    fn given_once_per_loadout_and_copy() {
        let mut g = StubGame::new(5, [0.0; 3]);
        let cfg = LoadoutConfig::default();
        let a = g.make(vimp_proto::EntityKind::Ped, 5, [0.0; 3], 0.0);
        let mut l = RemoteLoadout::default();
        assert_eq!(l.stow(&mut g, &cfg, a), None, "nothing known yet");
        assert!(l.set(&[7, 8]));
        assert_eq!(l.stow(&mut g, &cfg, a), Some(Stowed { given: 2, had: 0, failed: 0 }));
        assert_eq!(l.stow(&mut g, &cfg, a), None, "once");
        assert!(!l.set(&[8, 7]), "the same loadout");
        assert!(l.set(&[7, 8, 9]));
        assert_eq!(l.stow(&mut g, &cfg, a), Some(Stowed { given: 1, had: 2, failed: 0 }), "only the new one is given");
        l.forget_copy();
        let b = g.make(vimp_proto::EntityKind::Ped, 5, [0.0; 3], 0.0);
        assert_eq!(l.stow(&mut g, &cfg, b), Some(Stowed { given: 3, had: 0, failed: 0 }), "a remade copy gets all of it");
        assert_eq!(g.entities[&b].carried, vec![7, 8, 9]);
        assert_eq!(g.entities[&b].weapon, 0, "none put in its hand");
    }
}
