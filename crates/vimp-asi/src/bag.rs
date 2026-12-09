//! A carried bag (the stash bag) on other players' copies.
//!
//! What ReVIved-MP (DerpyLeader) found: a carried bag is not only a clothing item (the strap, which
//! the worn list has) but an outfit asset the player's outfit refers to, the way an NPC's outfit
//! refers to the asset it was dressed from. A 12-byte asset reference (three words, the bag's ends
//! in `..0401`). Put on with the game's apply-outfit command, it replaces everything the ped wears
//! unless the command's last argument is true, which keeps the clothes.
//!
//! - Read (the local player, every [`READ_EVERY`]): a new appearance request filled with what the
//!   ped wears (`_0xB50C7619AE6B8700(ped, req)`), its asset references read from the request's
//!   entry (the title's lookup at RVA 0x2772490 under the outfit lock at 0x7895AB8: count u32 at
//!   +0x6C, a pointer at +0x70 to 12-byte references), the request released. The bag is the last
//!   reference that is not a body ([`carried`]).
//! - Sent inside the look's item list as three tagged keys (no protocol change; a vimp that does
//!   not know them finds no slot for them and leaves them off).
//! - Put on (a copy, once its clothes are on and checked): the asset is streamed (the title's own
//!   streamer at RVA 0x7A0E80: out id, reference, owner 6 = scripts, 16 zero bytes, two empty
//!   completion records; the id written is the reference itself), waited for
//!   (`_0xFCB8DFE9665755DB(lo, hi)`), then `_0x33E80177B03DA5B6(ped, lo, hi, 1)`: the keep-clothes
//!   flag. Again whenever the copy is dressed anew.
//!
//! A bag dropped on the ground is not shared (ReVIved has no way for that yet either).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use vimp_client::GameRef;

use crate::ffi;
use crate::look::guarded_read;

/// The tags of the three words, in a key's low half (not item hashes the game knows).
const TAGS: [u32; 3] = [0x7642_6731, 0x7642_6732, 0x7642_6733];
pub type AssetRef = [u32; 3];

const CREATE: u64 = 0xF3C8_7E2F_9F2F_F6B1;
const CAPTURE: u64 = 0xB50C_7619_AE6B_8700;
const RELEASE: u64 = 0x8D7F_C247_5110_7432;
const IS_LOADED: u64 = 0xFCB8_DFE9_6657_55DB;
const APPLY: u64 = 0x33E8_0177_B03D_A5B6;

const LOOKUP: usize = 0x277_2490;
const LOOKUP_HEAD: [u8; 14] = *b"\x0f\xb7\xc1\x3b\x05\x3b\x10\x13\x05\x73\x21\xc1\xe0\x07";
const STREAM: usize = 0x7A_0E80;
const STREAM_HEAD: [u8; 17] = *b"\x56\x57\x48\x83\xec\x78\x4c\x89\xc8\x4c\x8b\x8c\x24\xb8\x00\x00\x00";
const LOCK: usize = 0x4B40;
const UNLOCK: usize = 0x4D9_DAB0;
const OUTFIT_LOCK: usize = 0x789_5AB8;
const OWNER_SCRIPTS: u8 = 6;
const REFS_COUNT: u64 = 0x6C;
const REFS_PTR: u64 = 0x70;
const MAX_REFS: u32 = 6;

/// The local player's references are read this often (a request filled and released each time).
pub const READ_EVERY: Duration = Duration::from_secs(3);
/// A bag waits this long after the copy's last dressing (its clothes settle).
const AFTER_DRESS: Duration = Duration::from_millis(500);
/// Streaming given up after this long.
const STREAM_WAIT: Duration = Duration::from_secs(25);

/// The three tagged keys for a reference.
pub fn tag(r: AssetRef) -> [u64; 3] {
    [0, 1, 2].map(|i| u64::from(TAGS[i]) | u64::from(r[i]) << 32)
}

/// The look's items without tagged keys, and the reference they carry (when all three are there).
pub fn split(items: &[u64]) -> (Vec<u64>, Option<AssetRef>) {
    let mut words: [Option<u32>; 3] = [None; 3];
    let mut rest = Vec::with_capacity(items.len());
    for &k in items {
        match TAGS.iter().position(|t| u64::from(*t) == k & 0xFFFF_FFFF) {
            Some(i) => words[i] = Some((k >> 32) as u32),
            None => rest.push(k),
        }
    }
    let r = match words {
        [Some(a), Some(b), Some(c)] => Some([a, b, c]),
        _ => None,
    };
    (rest, r)
}

/// The references in a request entry's list: `count` of them (capped) from `bytes`.
pub fn parse_refs(count: u32, bytes: &[u8]) -> Vec<AssetRef> {
    bytes
        .chunks_exact(12)
        .take(count.min(MAX_REFS) as usize)
        .map(|c| [0, 4, 8].map(|o| u32::from_le_bytes([c[o], c[o + 1], c[o + 2], c[o + 3]])))
        .filter(|r| r[0] != 0)
        .collect()
}

/// The bag among a ped's asset references: the last one that is not a body (a body's ends in
/// kind 4, `..04`; a player on an NPC model has one, a story player on foot none).
pub fn carried(refs: &[AssetRef]) -> Option<AssetRef> {
    refs.iter().rev().copied().find(|r| r[2] & 0xF != 4)
}

/// The request id cells of a reference (lo: words 0 and 1, hi: word 2).
pub fn id_cells(r: AssetRef) -> (u64, u64) {
    (u64::from(r[0]) | u64::from(r[1]) << 32, u64::from(r[2]))
}

/// The title's base, when the outfit lookup and streamer are as expected (checked once).
fn base() -> Option<usize> {
    static OK: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    *OK.get_or_init(|| {
        let base = crate::vehctl::image_base()?;
        let (mut a, mut b) = ([0u8; 14], [0u8; 17]);
        let ok = guarded_read((base + LOOKUP) as u64, &mut a) && a == LOOKUP_HEAD && guarded_read((base + STREAM) as u64, &mut b) && b == STREAM_HEAD;
        if !ok {
            ffi::log("vimp: bags: the title's outfit code is not as expected; carried bags are not shared");
        }
        ok.then_some(base)
    })
}

/// The outfit an NPC was dressed from: its first body reference (kind 4: its body and base
/// clothes; ReVIved-MP's A115). Its copies are dressed from it alone, the way the game dresses a new
/// ped. A ped with no body reference (only a bag, or none) gives none: its copy keeps its own look.
pub fn worn_from(refs: &[AssetRef]) -> Option<AssetRef> {
    refs.iter().copied().find(|r| r[2] & 0xF == 4)
}

/// The asset references of what `ped` wears (None: not readable now). The caller has checked the
/// ped still exists (the capture resolves the reference unchecked, and a ped gone from the pool
/// took the game down for ReVIved-MP); a ped without its clothing part is not captured (A126).
pub fn read_refs(ped: GameRef) -> Option<Vec<AssetRef>> {
    let base = base()?;
    if crate::pedguard::has(ped, &crate::pedguard::CLOTHING) != Some(true) {
        return None;
    }
    if !ffi::exists(CREATE) || !ffi::exists(CAPTURE) || !ffi::exists(RELEASE) {
        return None;
    }
    let req = ffi::call(CREATE, &[])[0] & 0xFFFF_FFFF;
    if req & 0xFFFF == 0xFFFF {
        return None;
    }
    let captured = ffi::call(CAPTURE, &[ped[0], ped[1], req])[0] & 0xFF != 0;
    let refs = captured.then(|| {
        // SAFETY: the title's lock and lookup (bytes checked), as its outfit code calls them; the
        // entry's fields are read through guarded reads.
        unsafe {
            let lock: unsafe extern "C" fn(usize) = std::mem::transmute(base + LOCK);
            let unlock: unsafe extern "C" fn(usize) = std::mem::transmute(base + UNLOCK);
            let lookup: unsafe extern "C" fn(u32) -> u64 = std::mem::transmute(base + LOOKUP);
            lock(base + OUTFIT_LOCK);
            let e = lookup(req as u32);
            let mut out = None;
            let mut c = [0u8; 4];
            let mut p = [0u8; 8];
            if e >= 0x10000 && guarded_read(e + REFS_COUNT, &mut c) && guarded_read(e + REFS_PTR, &mut p) {
                let n = u32::from_le_bytes(c).min(MAX_REFS);
                let at = u64::from_le_bytes(p);
                let mut bytes = vec![0u8; n as usize * 12];
                if n == 0 {
                    out = Some(Vec::new());
                } else if at >= 0x10000 && guarded_read(at, &mut bytes) {
                    out = Some(parse_refs(n, &bytes));
                }
            }
            unlock(base + OUTFIT_LOCK);
            out
        }
    });
    ffi::call(RELEASE, &[req]);
    refs.flatten()
}

/// Starts streaming the asset behind `r`; true when the title took it.
fn stream(r: AssetRef) -> bool {
    let Some(base) = base() else { return false };
    let (mut out, zero16, done, failed) = ([0u32; 3], [0u64; 2], [0u64; 4], [0u64; 4]);
    // SAFETY: the title's streamer (bytes checked) with its six arguments, as its own outfit code
    // passes them for a script-owned request.
    unsafe {
        let f: unsafe extern "C" fn(*mut u32, *const u32, u8, *const u64, *const u64, *const u64) -> u64 = std::mem::transmute(base + STREAM);
        f(out.as_mut_ptr(), r.as_ptr(), OWNER_SCRIPTS, zero16.as_ptr(), done.as_ptr(), failed.as_ptr());
    }
    out == r
}

enum State {
    /// Waiting for the copy's clothes.
    Wait,
    Streaming(Instant),
    /// Put on at this time.
    On(Instant),
    GaveUp,
}

/// Copies' bags (or, [`Bags::outfits`], NPC copies' whole outfits).
#[derive(Default)]
pub struct Bags {
    want: HashMap<GameRef, (AssetRef, State)>,
    pub off: bool,
    told: u32,
    /// Put on over the clothes (a bag) or in their place (an NPC's outfit).
    replace: bool,
}

impl Bags {
    /// NPC copies dressed from their original's outfit asset: the asset replaces what they wear.
    pub fn outfits() -> Self {
        Self { replace: true, ..Self::default() }
    }

    fn what(&self) -> &'static str {
        if self.replace { "an NPC's outfit" } else { "a player's bag" }
    }

    /// The bag `ped` should carry (None: none).
    pub fn set(&mut self, ped: GameRef, r: Option<AssetRef>) {
        match r {
            Some(r) if self.want.get(&ped).is_some_and(|w| w.0 == r) => {}
            Some(r) => {
                self.want.insert(ped, (r, State::Wait));
            }
            None => {
                self.want.remove(&ped);
            }
        }
    }

    fn log(&mut self, line: String) {
        if self.told < 30 {
            self.told += 1;
            ffi::log(&line);
        }
    }

    /// One step: `dressing(ped)` is whether the dresser is busy with it, `dressed_at(ped)` when it
    /// last put a look on.
    pub fn pump(&mut self, exists: &mut dyn FnMut(GameRef) -> bool, dressing: &dyn Fn(GameRef) -> bool, dressed_at: &dyn Fn(GameRef) -> Option<Instant>) {
        if self.off || self.want.is_empty() {
            return;
        }
        self.want.retain(|p, _| exists(*p));
        let peds: Vec<GameRef> = self.want.keys().copied().collect();
        for ped in peds {
            let Some((r, state)) = self.want.get(&ped).map(|(r, s)| (*r, s)) else { continue };
            let next = match state {
                State::GaveUp => continue,
                State::On(at) => {
                    // Dressed anew since: the apply took the bag off.
                    if dressed_at(ped).is_some_and(|d| d > *at) { Some(State::Wait) } else { continue }
                }
                State::Wait => {
                    if dressing(ped) || dressed_at(ped).is_some_and(|d| d.elapsed() < AFTER_DRESS) {
                        continue;
                    }
                    if !ffi::exists(IS_LOADED) || !ffi::exists(APPLY) {
                        self.off = true;
                        self.log(format!("vimp: outfits: this build lacks the outfit natives; {} is not shared", self.what()));
                        return;
                    }
                    if stream(r) {
                        Some(State::Streaming(Instant::now()))
                    } else {
                        self.log(format!("vimp: outfits: the game did not take {} {:08x}.{:08x}.{:08x}", self.what(), r[0], r[1], r[2]));
                        Some(State::GaveUp)
                    }
                }
                State::Streaming(since) => {
                    let since = *since;
                    let (lo, hi) = id_cells(r);
                    if ffi::call(IS_LOADED, &[lo, hi])[0] & 0xFF != 0 {
                        // The last argument keeps the clothes (a bag), or not (an NPC's outfit).
                        let keep = u64::from(!self.replace);
                        let ok = ffi::call(APPLY, &[ped[0], ped[1], lo, hi, keep])[0] & 0xFF != 0;
                        self.log(format!("vimp: outfits: {} put on its copy ({}, {:.1} s)", self.what(), if ok { "ok" } else { "refused" }, since.elapsed().as_secs_f32()));
                        Some(if ok { State::On(Instant::now()) } else { State::GaveUp })
                    } else if since.elapsed() > STREAM_WAIT {
                        self.log(format!("vimp: outfits: {} did not load in 25 s", self.what()));
                        Some(State::GaveUp)
                    } else {
                        continue;
                    }
                }
            };
            if let (Some(n), Some(w)) = (next, self.want.get_mut(&ped)) {
                w.1 = n;
            }
        }
    }

    pub fn clear(&mut self) {
        self.want.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_rides_in_the_look_and_comes_back() {
        let r = [0x38c6_b1c7, 0x44e2_1c90, 0xff0f_0401];
        let mut items = vec![0x1111_2222_3333_4444, 5];
        items.extend(tag(r));
        // In any order (looks are compared sorted).
        items.sort_unstable();
        let (rest, back) = split(&items);
        assert_eq!(back, Some(r));
        let mut want = vec![0x1111_2222_3333_4444, 5];
        want.sort_unstable();
        assert_eq!(rest, want);
        // A look without one, or with a word missing: no reference, and the tags are not items.
        assert_eq!(split(&[1, 2]), (vec![1, 2], None));
        let partial = &tag(r)[..2];
        assert_eq!(split(partial), (vec![], None));
    }

    #[test]
    fn references_are_parsed_and_capped() {
        let mut b = Vec::new();
        for r in [[1u32, 2, 3], [0, 9, 9], [4, 5, 6]] {
            for w in r {
                b.extend(w.to_le_bytes());
            }
        }
        assert_eq!(parse_refs(3, &b), vec![[1, 2, 3], [4, 5, 6]], "an empty slot is skipped");
        assert_eq!(parse_refs(1, &b), vec![[1, 2, 3]]);
        assert_eq!(parse_refs(99, &b).len(), 2, "never past the bytes");
        assert_eq!(id_cells([0x38c6_b1c7, 0x44e2_1c90, 0xff0f_0401]), (0x44e2_1c90_38c6_b1c7, 0xff0f_0401));
        let (body, bag) = ([1, 2, 0xff07_0404], [3, 4, 0xff0f_0401]);
        assert_eq!(carried(&[body, bag]), Some(bag));
        assert_eq!(carried(&[bag, body]), Some(bag), "a body after it is skipped");
        assert_eq!(carried(&[body]), None, "an NPC model's own body is no bag");
        assert_eq!(carried(&[]), None);
        assert_eq!(worn_from(&[body, bag]), Some(body), "an NPC is dressed from its first body");
        assert_eq!(worn_from(&[bag, body]), Some(body), "a bag first is passed over");
        assert_eq!(worn_from(&[bag]), None, "a bag alone dresses nothing");
        assert_eq!(worn_from(&[]), None);
    }

    #[test]
    fn a_bag_waits_for_the_clothes_and_is_dropped_with_them() {
        let mut b = Bags::default();
        let p = [1, 2];
        b.set(p, Some([1, 2, 3]));
        // While the dresser works on the copy nothing is done (no game calls are made).
        b.pump(&mut |_| true, &|_| true, &|_| None);
        assert!(matches!(b.want[&p].1, State::Wait));
        b.set(p, Some([1, 2, 3]));
        assert!(matches!(b.want[&p].1, State::Wait), "the same bag keeps its state");
        b.set(p, None);
        assert!(b.want.is_empty(), "no bag any more");
        b.set(p, Some([1, 2, 3]));
        b.pump(&mut |_| false, &|_| false, &|_| None);
        assert!(b.want.is_empty(), "the copy is gone");
    }
}
