//! Detailed vehicle state, after RageCoop's vehicle sync (github.com/RAGECOOP/RAGECOOP-V, MIT;
//! the design, not its code):
//! - every update ([`crate::EntityState`]) carries the vehicle's switches ([`vehicle_flags`]:
//!   engine, lights, siren, horn, indicators...) and which of them its owner's game could read;
//! - about twice a second its owner sends the rest as a [`VehicleDetail`]: colours, mods, plate,
//!   livery, lock, broken windows, open and broken doors, burst tyres, body/engine/tank health,
//!   and (GTA VI) its looks: the recipe it wears in each look category (paint, neon, tint, styling).
//!
//! Every field is optional (`has`): a field the owner's game cannot read is left out and never
//! applied as a zero. Receivers apply only what changed (see vimp-client's `vehicle` module).

use crate::codec::{DecodeError, Reader, Result, Writer};

/// Most mod slots in one detail.
pub const MAX_MODS: usize = 64;
/// Longest plate text (bytes).
pub const MAX_PLATE: usize = 16;
/// Most look categories in one detail.
pub const MAX_LOOKS: usize = 32;
/// Most fitted items in one detail (GTA VI cars have 130-160), 4 bytes each: a detail with them
/// still fits one unreliable packet.
pub const MAX_FITTED: usize = 200;

/// [`crate::EntityState::vehicle_flags`] bits: a vehicle's switches, sent with every update.
/// [`crate::EntityState::vehicle_known`] has the same bits for those its owner's game could read.
pub mod vehicle_flags {
    pub const ENGINE: u16 = 1;
    pub const LIGHTS: u16 = 2;
    pub const HIGH_BEAMS: u16 = 4;
    pub const SIREN: u16 = 8;
    pub const HORN: u16 = 16;
    pub const INDICATOR_LEFT: u16 = 32;
    pub const INDICATOR_RIGHT: u16 = 64;
    pub const BRAKE_LIGHTS: u16 = 128;
    /// Not a switch: [`crate::EntityState::steer`] holds the owner's steering.
    pub const STEER: u16 = 256;
    /// Not a switch: [`crate::EntityState::throttle`], `brake` and `handbrake` hold its pedals.
    pub const PEDALS: u16 = 512;
    /// Every bit above, in order.
    pub const ALL: [u16; 8] = [ENGINE, LIGHTS, HIGH_BEAMS, SIREN, HORN, INDICATOR_LEFT, INDICATOR_RIGHT, BRAKE_LIGHTS];
}

/// [`VehicleDetail::has`] bits: which fields a detail carries.
pub mod detail {
    pub const COLOURS: u16 = 1;
    pub const MODS: u16 = 2;
    pub const PLATE: u16 = 4;
    pub const LIVERY: u16 = 8;
    pub const LOCK: u16 = 16;
    /// Broken windows, open and broken doors, burst tyres.
    pub const DAMAGE: u16 = 32;
    pub const BODY_HEALTH: u16 = 64;
    pub const ENGINE_HEALTH: u16 = 128;
    pub const PETROL_HEALTH: u16 = 256;
    /// GTA VI looks: [`super::VehicleDetail::looks`].
    pub const LOOKS: u16 = 512;
    /// GTA VI: every item fitted, [`super::VehicleDetail::fitted`].
    pub const FITTED: u16 = 1024;
}

/// A vehicle's full state beyond its transform. Fields outside `has` are left at their default.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VehicleDetail {
    /// [`detail`] bits.
    pub has: u16,
    /// Primary, secondary, pearlescent and wheel colour (the game's colour indices).
    pub colours: [u16; 4],
    /// Mod slots set: (slot, index), index -1 stock; sorted by slot.
    pub mods: Vec<(u8, i16)>,
    pub plate: String,
    /// -1 none.
    pub livery: i16,
    /// The game's door lock status.
    pub lock: u8,
    /// Bit i: window i broken (gone).
    pub windows_broken: u8,
    /// Bit i: door i open (fully open, as the game reads it).
    pub doors_open: u8,
    /// Bit i: door i broken off.
    pub doors_broken: u8,
    /// Bit i: tyre i burst.
    pub tyres_burst: u8,
    /// Health as the game reads it (GTA VI: 0..1 for body and engine).
    pub body_health: f32,
    pub engine_health: f32,
    pub petrol_health: f32,
    /// GTA VI looks, (category, recipe) sorted by category: the recipe (a joaat hash) the vehicle
    /// wears in each look category its owner's game could read, 0 for none. A category left out
    /// is not known and is left as it is.
    pub looks: Vec<(u32, u32)>,
    /// GTA VI: the hashes of every item fitted to the vehicle (paint, parts, styling: its whole
    /// look), sorted. A receiver fits these and takes off the rest.
    pub fitted: Vec<u32>,
}

fn finite(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

/// `s` cut to at most `max` bytes, on a character boundary.
fn clip(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

impl VehicleDetail {
    pub fn carries(&self, bit: u16) -> bool {
        self.has & bit != 0
    }

    /// The same detail with the fields outside `has` at their default, mods sorted and capped,
    /// the plate capped: as it comes back from the wire.
    pub fn normalized(mut self) -> Self {
        let d = Self::default();
        if !self.carries(detail::COLOURS) {
            self.colours = d.colours;
        }
        if self.carries(detail::MODS) {
            self.mods.sort_by_key(|m| m.0);
            self.mods.dedup_by_key(|m| m.0);
            self.mods.truncate(MAX_MODS);
        } else {
            self.mods.clear();
        }
        if self.carries(detail::PLATE) {
            self.plate = clip(&self.plate, MAX_PLATE).to_string();
        } else {
            self.plate.clear();
        }
        if !self.carries(detail::LIVERY) {
            self.livery = d.livery;
        }
        if !self.carries(detail::LOCK) {
            self.lock = 0;
        }
        if !self.carries(detail::DAMAGE) {
            (self.windows_broken, self.doors_open, self.doors_broken, self.tyres_burst) = (0, 0, 0, 0);
        }
        for (bit, v) in [(detail::BODY_HEALTH, &mut self.body_health), (detail::ENGINE_HEALTH, &mut self.engine_health), (detail::PETROL_HEALTH, &mut self.petrol_health)] {
            *v = if self.has & bit != 0 { finite(*v) } else { 0.0 };
        }
        if self.carries(detail::LOOKS) {
            self.looks.sort_by_key(|l| l.0);
            self.looks.dedup_by_key(|l| l.0);
            self.looks.truncate(MAX_LOOKS);
        } else {
            self.looks.clear();
        }
        if self.carries(detail::FITTED) {
            self.fitted.sort_unstable();
            self.fitted.dedup();
            self.fitted.truncate(MAX_FITTED);
        } else {
            self.fitted.clear();
        }
        self
    }

    /// `newer` over this: its fields where it has them, this one's elsewhere.
    pub fn merged(&self, newer: &VehicleDetail) -> VehicleDetail {
        let mut m = self.clone();
        m.has |= newer.has;
        if newer.carries(detail::COLOURS) {
            m.colours = newer.colours;
        }
        if newer.carries(detail::MODS) {
            m.mods = newer.mods.clone();
        }
        if newer.carries(detail::PLATE) {
            m.plate = newer.plate.clone();
        }
        if newer.carries(detail::LIVERY) {
            m.livery = newer.livery;
        }
        if newer.carries(detail::LOCK) {
            m.lock = newer.lock;
        }
        if newer.carries(detail::DAMAGE) {
            (m.windows_broken, m.doors_open, m.doors_broken, m.tyres_burst) = (newer.windows_broken, newer.doors_open, newer.doors_broken, newer.tyres_burst);
        }
        if newer.carries(detail::BODY_HEALTH) {
            m.body_health = newer.body_health;
        }
        if newer.carries(detail::ENGINE_HEALTH) {
            m.engine_health = newer.engine_health;
        }
        if newer.carries(detail::PETROL_HEALTH) {
            m.petrol_health = newer.petrol_health;
        }
        if newer.carries(detail::LOOKS) {
            m.looks = newer.looks.clone();
        }
        if newer.carries(detail::FITTED) {
            m.fitted = newer.fitted.clone();
        }
        m
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.var(u64::from(self.has));
        if self.carries(detail::COLOURS) {
            for c in self.colours {
                w.var(u64::from(c));
            }
        }
        if self.carries(detail::MODS) {
            let n = self.mods.len().min(MAX_MODS);
            w.var(n as u64);
            for (slot, index) in self.mods.iter().take(n) {
                w.u8(*slot).ivar(i64::from(*index));
            }
        }
        if self.carries(detail::PLATE) {
            w.str(clip(&self.plate, MAX_PLATE));
        }
        if self.carries(detail::LIVERY) {
            w.ivar(i64::from(self.livery));
        }
        if self.carries(detail::LOCK) {
            w.u8(self.lock);
        }
        if self.carries(detail::DAMAGE) {
            w.u8(self.windows_broken).u8(self.doors_open).u8(self.doors_broken).u8(self.tyres_burst);
        }
        if self.carries(detail::BODY_HEALTH) {
            w.f32(self.body_health);
        }
        if self.carries(detail::ENGINE_HEALTH) {
            w.f32(self.engine_health);
        }
        if self.carries(detail::PETROL_HEALTH) {
            w.f32(self.petrol_health);
        }
        if self.carries(detail::LOOKS) {
            let n = self.looks.len().min(MAX_LOOKS);
            w.var(n as u64);
            for (category, recipe) in self.looks.iter().take(n) {
                w.var(u64::from(*category)).var(u64::from(*recipe));
            }
        }
        if self.carries(detail::FITTED) {
            let n = self.fitted.len().min(MAX_FITTED);
            w.var(n as u64);
            for item in self.fitted.iter().take(n) {
                w.u32(*item);
            }
        }
    }

    pub(crate) fn read(r: &mut Reader) -> Result<Self> {
        let has = r.var()?;
        let has = u16::try_from(has).map_err(|_| DecodeError::BadTag("vehicle detail fields", has))?;
        let mut d = VehicleDetail { has, livery: 0, ..Default::default() };
        if d.carries(detail::COLOURS) {
            for c in d.colours.iter_mut() {
                *c = r.var()?.min(u64::from(u16::MAX)) as u16;
            }
        }
        if d.carries(detail::MODS) {
            let n = r.list_len()?;
            if n > MAX_MODS {
                return Err(DecodeError::TooLong(n));
            }
            let mut mods = Vec::with_capacity(n);
            for _ in 0..n {
                let slot = r.u8()?;
                let index = r.ivar()?.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
                mods.push((slot, index));
            }
            d.mods = mods;
        }
        if d.carries(detail::PLATE) {
            let n = r.len(MAX_PLATE)?;
            d.plate = String::from_utf8(r.take(n)?.to_vec()).map_err(|_| DecodeError::BadUtf8)?;
        }
        if d.carries(detail::LIVERY) {
            d.livery = r.ivar()?.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
        }
        if d.carries(detail::LOCK) {
            d.lock = r.u8()?;
        }
        if d.carries(detail::DAMAGE) {
            (d.windows_broken, d.doors_open, d.doors_broken, d.tyres_burst) = (r.u8()?, r.u8()?, r.u8()?, r.u8()?);
        }
        if d.carries(detail::BODY_HEALTH) {
            d.body_health = finite(r.f32()?);
        }
        if d.carries(detail::ENGINE_HEALTH) {
            d.engine_health = finite(r.f32()?);
        }
        if d.carries(detail::PETROL_HEALTH) {
            d.petrol_health = finite(r.f32()?);
        }
        if d.carries(detail::LOOKS) {
            let n = r.list_len()?;
            if n > MAX_LOOKS {
                return Err(DecodeError::TooLong(n));
            }
            let mut looks = Vec::with_capacity(n);
            for _ in 0..n {
                let hash = |v: u64| u32::try_from(v).map_err(|_| DecodeError::BadTag("look hash", v));
                looks.push((hash(r.var()?)?, hash(r.var()?)?));
            }
            d.looks = looks;
        }
        if d.carries(detail::FITTED) {
            let n = r.list_len()?;
            if n > MAX_FITTED {
                return Err(DecodeError::TooLong(n));
            }
            let mut fitted = Vec::with_capacity(n);
            for _ in 0..n {
                fitted.push(r.u32()?);
            }
            d.fitted = fitted;
        }
        Ok(d.normalized())
    }
}

pub(crate) fn write_details(w: &mut Writer, d: &[(u32, VehicleDetail)]) {
    w.var(d.len() as u64);
    for (id, v) in d {
        w.var(u64::from(*id));
        v.write(w);
    }
}

pub(crate) fn read_details(r: &mut Reader) -> Result<Vec<(u32, VehicleDetail)>> {
    let n = r.list_len()?;
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        v.push((r.var()? as u32, VehicleDetail::read(r)?));
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ClientMsg, ServerMsg};

    fn full() -> VehicleDetail {
        VehicleDetail {
            has: 0x7FF,
            colours: [12, 0, 111, 156],
            mods: vec![(0, 2), (11, 3), (48, -1)],
            plate: "VICE 42".into(),
            livery: 3,
            lock: 2,
            windows_broken: 0b0101,
            doors_open: 0b10_0001,
            doors_broken: 0b1_0000,
            tyres_burst: 0b11_0000,
            body_health: 0.75,
            engine_health: 0.5,
            petrol_health: 1000.0,
            looks: vec![(0x1234_5678, 0x9ABC_DEF0), (0xFFFF_FFFF, 0)],
            fitted: vec![3, 0x8599_923F, 0xFFFF_FFFF],
        }
    }

    #[test]
    fn details_round_trip() {
        let all = full();
        let m = ServerMsg::VehicleDetails(vec![(7, all.clone()), (9, VehicleDetail { has: detail::LOCK | detail::ENGINE_HEALTH, lock: 1, engine_health: 0.2, ..Default::default() })]);
        assert_eq!(ServerMsg::decode(&m.encode()).unwrap(), m);
        let c = ClientMsg::VehicleDetails(vec![(1, all)]);
        assert_eq!(ClientMsg::decode(&c.encode()).unwrap(), c);
        let none = ClientMsg::VehicleDetails(vec![(1, VehicleDetail::default())]);
        assert_eq!(ClientMsg::decode(&none.encode()).unwrap(), none, "a detail that carries nothing");
    }

    #[test]
    fn only_carried_fields_are_sent() {
        let lock_only = VehicleDetail { has: detail::LOCK, lock: 4, plate: "not sent".into(), body_health: 0.3, ..Default::default() };
        let ServerMsg::VehicleDetails(back) = ServerMsg::decode(&ServerMsg::VehicleDetails(vec![(1, lock_only)]).encode()).unwrap() else { panic!() };
        assert_eq!(back[0].1, VehicleDetail { has: detail::LOCK, lock: 4, ..Default::default() });
        // id 1, has 16, lock: 1 + 1 + 1 + 1 + 1 bytes (tag, count, id, has, lock).
        assert_eq!(ServerMsg::VehicleDetails(vec![(1, back[0].1.clone())]).encode().len(), 5);
    }

    #[test]
    fn hostile_details_are_refused_or_cleaned() {
        // A plate longer than MAX_PLATE is cut when sent.
        let long = VehicleDetail { has: detail::PLATE, plate: "ÄBCDEFGHIJKLMNOPQRSTUV".into(), ..Default::default() };
        let ClientMsg::VehicleDetails(back) = ClientMsg::decode(&ClientMsg::VehicleDetails(vec![(1, long)]).encode()).unwrap() else { panic!() };
        assert!(back[0].1.plate.len() <= MAX_PLATE && back[0].1.plate.starts_with('Ä'));
        // ...and refused when it arrives longer anyway.
        let mut w = Writer::new();
        w.u8(17).var(1).var(1).var(u64::from(detail::PLATE)).str("ABCDEFGHIJKLMNOPQ");
        assert!(matches!(ClientMsg::decode(&w.buf), Err(DecodeError::TooLong(17))));
        // Too many mods.
        let mut w = Writer::new();
        w.u8(17).var(1).var(1).var(u64::from(detail::MODS)).var(MAX_MODS as u64 + 1);
        for i in 0..=MAX_MODS {
            w.u8(i as u8).ivar(0);
        }
        assert!(matches!(ClientMsg::decode(&w.buf), Err(DecodeError::TooLong(_))));
        // Unknown field bits beyond u16, and non-finite health.
        let mut w = Writer::new();
        w.u8(17).var(1).var(1).var(1 << 20);
        assert!(ClientMsg::decode(&w.buf).is_err());
        let nan = VehicleDetail { has: detail::BODY_HEALTH, body_health: f32::NAN, ..Default::default() };
        let ClientMsg::VehicleDetails(back) = ClientMsg::decode(&ClientMsg::VehicleDetails(vec![(1, nan)]).encode()).unwrap() else { panic!() };
        assert_eq!(back[0].1.body_health, 0.0);
    }

    #[test]
    fn merging_keeps_what_a_sample_lacks() {
        let a = full();
        let b = VehicleDetail { has: detail::LOCK, lock: 0, ..Default::default() };
        let m = a.merged(&b);
        assert_eq!(m.lock, 0);
        assert_eq!(m.plate, "VICE 42");
        assert_eq!(m.has, a.has);
        let c = VehicleDetail::default().merged(&b);
        assert_eq!(c.has, detail::LOCK);
    }

    #[test]
    fn looks_are_sorted_capped_and_refused_when_too_many() {
        let d = VehicleDetail { has: detail::LOOKS, looks: vec![(9, 1), (3, 2), (9, 5)], ..Default::default() };
        let ClientMsg::VehicleDetails(back) = ClientMsg::decode(&ClientMsg::VehicleDetails(vec![(1, d)]).encode()).unwrap() else { panic!() };
        assert_eq!(back[0].1.looks, vec![(3, 2), (9, 1)]);
        let mut w = Writer::new();
        w.u8(17).var(1).var(1).var(u64::from(detail::LOOKS)).var(MAX_LOOKS as u64 + 1);
        for i in 0..=MAX_LOOKS {
            w.var(i as u64).var(0);
        }
        assert!(matches!(ClientMsg::decode(&w.buf), Err(DecodeError::TooLong(_))));
        // A hash past 32 bits is refused.
        let mut w = Writer::new();
        w.u8(17).var(1).var(1).var(u64::from(detail::LOOKS)).var(1).var(1 << 40).var(0);
        assert!(ClientMsg::decode(&w.buf).is_err());
    }

    #[test]
    fn fitted_items_are_sorted_bounded_and_fit_a_car() {
        let d = VehicleDetail { has: detail::FITTED, fitted: vec![9, 3, 9, 1], ..Default::default() };
        let ClientMsg::VehicleDetails(back) = ClientMsg::decode(&ClientMsg::VehicleDetails(vec![(1, d)]).encode()).unwrap() else { panic!() };
        assert_eq!(back[0].1.fitted, vec![1, 3, 9]);
        // A car's 160 items go in one detail.
        let car = VehicleDetail { has: detail::FITTED, fitted: (0..160u32).map(|i| i.wrapping_mul(0x9E37_79B9)).collect(), ..Default::default() };
        let ClientMsg::VehicleDetails(back) = ClientMsg::decode(&ClientMsg::VehicleDetails(vec![(1, car)]).encode()).unwrap() else { panic!() };
        assert_eq!(back[0].1.fitted.len(), 160);
        let mut w = Writer::new();
        w.u8(17).var(1).var(1).var(u64::from(detail::FITTED)).var(MAX_FITTED as u64 + 1);
        for i in 0..=MAX_FITTED {
            w.u32(i as u32);
        }
        assert!(matches!(ClientMsg::decode(&w.buf), Err(DecodeError::TooLong(_))));
        // A full list with every other field still fits one unreliable packet (1136 bytes).
        let mut big = full();
        big.fitted = (0..MAX_FITTED as u32).map(|i| i.wrapping_mul(0x9E37_79B9) | 0x8000_0000).collect();
        assert!(ServerMsg::VehicleDetails(vec![(u32::MAX, big)]).encode().len() <= 1136);
    }
}
