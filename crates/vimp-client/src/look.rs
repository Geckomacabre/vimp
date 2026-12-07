//! Appearance sync: other players' replicas wear what they wear.
//!
//! - Each client reads its player's worn items (clothing, hair: `Game::worn_look`) every
//!   `appearance_interval_ms` and sends its look (model and keys) when it changed, compared as a
//!   set (the game may list the same items in another order); the server keeps it for late
//!   joiners and passes it on.
//! - A replica is dressed (`Game::apply_look`) when its look arrives or changes, and again when it
//!   is made anew (respawned, model changed), but only while the replica has the look's model:
//!   items are made for a body.
//! - Population clones are not dressed (the game dresses its own ambient peds).

use vimp_proto::MAX_LOOK_ITEMS;

use crate::game::{Game, GameRef};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppearanceConfig {
    /// Send this player's look and dress others' replicas (`appearance` in vimp.ini).
    pub enabled: bool,
    /// How often the worn items are read (ms; `appearance_interval_ms`).
    pub interval_ms: u64,
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self { enabled: true, interval_ms: 1000 }
    }
}

/// The look as compared: the model and the keys sorted.
fn canonical(model: u64, items: &[u64]) -> (u64, Vec<u64>) {
    let mut v: Vec<u64> = items.iter().copied().take(MAX_LOOK_ITEMS).collect();
    v.sort_unstable();
    (model, v)
}

/// The local player's side: what was sent, and when to look next.
#[derive(Debug, Default)]
pub struct LookSender {
    sent: Option<(u64, Vec<u64>)>,
    next_ms: u64,
}

impl LookSender {
    /// The look to send now (model, keys in the game's order), if it is time and it changed.
    pub fn poll(&mut self, g: &mut dyn Game, cfg: &AppearanceConfig, ped: GameRef, model: u64, now_ms: u64) -> Option<(u64, Vec<u64>)> {
        if !cfg.enabled || now_ms < self.next_ms || model == 0 {
            return None;
        }
        self.next_ms = now_ms + cfg.interval_ms.max(100);
        let mut items = g.worn_look(ped)?;
        items.truncate(MAX_LOOK_ITEMS);
        let c = canonical(model, &items);
        if self.sent.as_ref() == Some(&c) {
            return None;
        }
        self.sent = Some(c);
        Some((model, items))
    }

    /// A new session: the look is sent again.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// A remote player's look, numbered so a replica is dressed once per look.
#[derive(Debug, Clone, Default)]
pub struct RemoteLook {
    pub model: u64,
    pub items: Vec<u64>,
    pub generation: u32,
    /// The replica dressed in it (entity, generation).
    pub applied: Option<(GameRef, u32)>,
}

impl RemoteLook {
    /// A look arrived: kept (and to be applied) if it is another one.
    pub fn set(&mut self, model: u64, items: Vec<u64>) -> bool {
        if canonical(self.model, &self.items) == canonical(model, &items) && self.generation > 0 {
            return false;
        }
        self.model = model;
        self.items = items;
        self.generation += 1;
        true
    }

    /// Dresses `replica` (with `model`) if it is not yet in this look. True if applied.
    pub fn dress(&mut self, g: &mut dyn Game, cfg: &AppearanceConfig, replica: GameRef, model: u64) -> bool {
        if !cfg.enabled || self.generation == 0 || model != self.model || self.applied == Some((replica, self.generation)) {
            return false;
        }
        g.apply_look(replica, &self.items);
        self.applied = Some((replica, self.generation));
        true
    }

    /// The replica is gone (or remade): the next one is dressed again.
    pub fn forget_replica(&mut self) {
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
        let cfg = AppearanceConfig::default();
        let mut s = LookSender::default();
        g.entities.get_mut(&me).unwrap().look = vec![3, 1, 2];
        assert_eq!(s.poll(&mut g, &cfg, me, 5, 0), Some((5, vec![3, 1, 2])), "the game's order");
        g.entities.get_mut(&me).unwrap().look = vec![1, 2, 3];
        assert_eq!(s.poll(&mut g, &cfg, me, 5, 500), None, "not before the interval");
        assert_eq!(s.poll(&mut g, &cfg, me, 5, 1000), None, "the same items in another order");
        g.entities.get_mut(&me).unwrap().look = vec![];
        assert_eq!(s.poll(&mut g, &cfg, me, 5, 2000), Some((5, vec![])), "wearing nothing is a look");
        assert_eq!(s.poll(&mut g, &cfg, [9, 9], 5, 3000), None, "unknown: nothing sent");
        assert_eq!(s.poll(&mut g, &cfg, me, 6, 4000), Some((6, vec![])), "another model");
    }

    #[test]
    fn dressed_once_per_look_and_replica() {
        let mut g = StubGame::new(5, [0.0; 3]);
        let cfg = AppearanceConfig::default();
        let a = g.make(vimp_proto::EntityKind::Ped, 5, [0.0; 3], 0.0);
        let mut l = RemoteLook::default();
        assert!(!l.dress(&mut g, &cfg, a, 5), "no look yet");
        assert!(l.set(5, vec![7, 8]));
        assert!(!l.dress(&mut g, &cfg, a, 6), "another body");
        assert!(l.dress(&mut g, &cfg, a, 5));
        assert!(!l.dress(&mut g, &cfg, a, 5), "once");
        assert!(!l.set(5, vec![8, 7]), "the same look");
        assert!(l.set(5, vec![8]));
        assert!(l.dress(&mut g, &cfg, a, 5), "a new look");
        l.forget_replica();
        assert!(l.dress(&mut g, &cfg, a, 5), "a remade replica");
        assert_eq!(g.entities[&a].looks_applied, 3);
        assert_eq!(g.entities[&a].look, vec![8]);
    }
}
