//! Two fixed-size tables of the title that a multiplayer mod can fill (build b99f876b; RVAs from
//! the image's preferred base 0x140000000). Both were found by ReVIved-MP (DerpyLeader), whose
//! cars and object scans filled them until the game stopped.
//!
//! **New vehicles.** The world entity manager (pointer at RVA 0x99AAD30) lists each vehicle made
//! from parameters until the title's post-create step has run, in a table of 100 entries at
//! +0x3290: `u32 capacity, u32 count, u32 ids[100]` (an id is the vehicle object's +0x9C). The
//! insert has no bounds check and the next field is a lock word, so the 101st entry deadlocks the
//! game. The post-create step is run by the title's vehicle spawner for each request it made; the
//! only caller of the title's create-from-parameters found is that spawner, and vimp's cars come from the title's
//! own async create command, so they should leave the table by themselves. This module checks
//! that rather than trusting it:
//! - no new vehicle is asked for while the table holds [`MAX_PENDING`] or more;
//! - a car vimp made that is still listed [`SETTLE`] after it appeared is taken off with the
//!   title's own remove (RVA 0x3F30D40, `(manager, vehicle)`: takes the table's write lock and
//!   removes the id if present), as is one about to be deleted; each case is logged.
//!
//! **Script references.** Every 16-byte script reference takes an entry of one fixed pool (pointer
//! at RVA 0x98F84A0: capacity u32 +0x0C, in use u32 +0x10) until its entity dies, and the title
//! traps when it is empty. Listing all objects makes one per object (thousands), so object listings
//! are skipped while the pool is more than [`REF_POOL_MAX_USE`] used.

use crate::look::guarded_read;

const MANAGER: usize = 0x99A_AD30;
const VEHICLE_SET: u64 = 0x3290;
const REMOVE: usize = 0x3F3_0D40;
/// The remove's first bytes: its prologue and its read of the vehicle table's lock word (+0x3458).
const REMOVE_HEAD: [u8; 22] = *b"\x41\x57\x41\x56\x41\x55\x41\x54\x56\x57\x55\x53\x48\x83\xec\x28\x8b\x81\x58\x34\x00\x00";
const REF_POOL: usize = 0x98F_84A0;

/// The table's size on this build (anything else: not the table this was written for).
pub const CAPACITY: u32 = 100;
/// New vehicles wait while this many are listed.
pub const MAX_PENDING: u32 = 60;
/// A car of ours still listed this long after it appeared has not been finished by the title.
pub const SETTLE: std::time::Duration = std::time::Duration::from_secs(3);
/// Object listings are skipped above this share of the reference pool in use (larp itself stops
/// making object references at half; this leaves the game's scripts more).
pub const REF_POOL_MAX_USE: f32 = 0.25;

/// The vehicle table: count and ids (only the first `count`, at most the capacity).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub capacity: u32,
    pub ids: Vec<u32>,
}

impl Pending {
    /// Room for one more vehicle (an unknown layout: none).
    pub fn room(&self) -> bool {
        self.capacity == CAPACITY && (self.ids.len() as u32) < MAX_PENDING
    }
}

/// The table read through `read(addr, buf)` (true when the bytes were readable), from the
/// manager's address. None: unreadable or not shaped as expected.
pub fn read_table(manager: u64, read: &mut impl FnMut(u64, &mut [u8]) -> bool) -> Option<Pending> {
    let mut head = [0u8; 8];
    if manager < 0x10000 || !read(manager + VEHICLE_SET, &mut head) {
        return None;
    }
    let capacity = u32::from_le_bytes(head[..4].try_into().ok()?);
    let count = u32::from_le_bytes(head[4..].try_into().ok()?);
    if capacity != CAPACITY {
        return None;
    }
    // A count past the capacity has already run over the lock word: report it as full.
    let n = count.min(capacity) as usize;
    let mut ids = vec![0u8; n * 4];
    if n > 0 && !read(manager + VEHICLE_SET + 8, &mut ids) {
        return None;
    }
    let mut ids: Vec<u32> = ids.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    if count > capacity {
        ids.resize(capacity as usize, 0);
    }
    Some(Pending { capacity, ids })
}

/// Share of a pool in use, from its header bytes at +0x0C (capacity) and +0x10 (in use).
pub fn pool_use(header: &[u8; 0x14]) -> Option<f32> {
    let cap = u32::from_le_bytes(header[0x0C..0x10].try_into().ok()?);
    let used = u32::from_le_bytes(header[0x10..0x14].try_into().ok()?);
    (cap != 0 && used <= cap).then(|| used as f32 / cap as f32)
}

fn read_ptr(at: u64) -> Option<u64> {
    let mut b = [0u8; 8];
    guarded_read(at, &mut b).then(|| u64::from_le_bytes(b)).filter(|p| *p >= 0x10000)
}

fn manager() -> Option<u64> {
    let base = crate::vehctl::image_base()? as u64;
    read_ptr(base + MANAGER as u64)
}

/// The vehicle table now (None: not this build, or not readable).
pub fn vehicles() -> Option<Pending> {
    read_table(manager()?, &mut guarded_read)
}

/// The reference pool's share in use (None: not readable).
pub fn ref_pool_use() -> Option<f32> {
    let base = crate::vehctl::image_base()? as u64;
    let pool = read_ptr(base + REF_POOL as u64)?;
    let mut h = [0u8; 0x14];
    guarded_read(pool, &mut h).then(|| pool_use(&h)).flatten()
}

fn remove_ok(base: usize) -> bool {
    static OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OK.get_or_init(|| {
        let mut b = [0u8; 22];
        let ok = guarded_read((base + REMOVE) as u64, &mut b) && b == REMOVE_HEAD;
        if !ok {
            crate::ffi::log("vimp: pending vehicles: the title's remove is not as expected; vimp's cars are only watched");
        }
        ok
    })
}

/// Whether `vehicle` is listed, and if so (and `drop`), takes it off with the title's remove.
/// None: not a vehicle now, or the table could not be read.
pub fn check(vehicle: [u64; 2], drop: bool) -> Option<bool> {
    let mgr = manager()?;
    crate::vehctl::with_object(vehicle, |base, object| {
        // SAFETY: a live vehicle object, under the script lock (`with_object`).
        let id = unsafe { crate::vehctl::object_id(object) };
        let listed = read_table(mgr, &mut guarded_read)?.ids.contains(&id);
        if listed && drop && remove_ok(base) {
            // SAFETY: the title's remove at the checked address, with the manager it reads and a
            // live vehicle, as its post-create step calls it.
            let remove: unsafe extern "C" fn(usize, usize) = unsafe { std::mem::transmute(base + REMOVE) };
            unsafe { remove(mgr as usize, object) };
        }
        Some(listed)
    })
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(cap: u32, count: u32, ids: &[u32]) -> Vec<u8> {
        let mut m = vec![0u8; 0x3290];
        m.extend(cap.to_le_bytes());
        m.extend(count.to_le_bytes());
        for i in 0..100 {
            m.extend(ids.get(i).copied().unwrap_or(0).to_le_bytes());
        }
        m.extend(0u32.to_le_bytes()); // the next table's lock word
        m
    }

    fn reader(mem: &[u8], at: u64) -> impl FnMut(u64, &mut [u8]) -> bool + '_ {
        move |a, buf| {
            let Some(off) = a.checked_sub(at).map(|o| o as usize) else { return false };
            match mem.get(off..off + buf.len()) {
                Some(s) => {
                    buf.copy_from_slice(s);
                    true
                }
                None => false,
            }
        }
    }

    #[test]
    fn the_vehicle_table_is_read_and_bounded() {
        let at = 0x7_0000_0000;
        let mem = table(100, 3, &[7, 8, 9]);
        let p = read_table(at, &mut reader(&mem, at)).unwrap();
        assert_eq!(p.ids, [7, 8, 9]);
        assert!(p.room());

        let full: Vec<u32> = (1..=60).collect();
        let mem = table(100, 60, &full);
        assert!(!read_table(at, &mut reader(&mem, at)).unwrap().room(), "60 listed: wait");

        // Run over: reported full, never read past the table.
        let mem = table(100, 101, &full);
        let p = read_table(at, &mut reader(&mem, at)).unwrap();
        assert_eq!(p.ids.len(), 100);
        assert!(!p.room());

        // Another layout, an unreadable manager, a null manager.
        let mem = table(64, 1, &[1]);
        assert!(read_table(at, &mut reader(&mem, at)).is_none());
        assert!(read_table(at, &mut |_, _| false).is_none());
        assert!(read_table(0, &mut reader(&mem, 0)).is_none());
    }

    #[test]
    fn pool_use_reads_the_header() {
        let mut h = [0u8; 0x14];
        h[0x0C..0x10].copy_from_slice(&1000u32.to_le_bytes());
        h[0x10..0x14].copy_from_slice(&250u32.to_le_bytes());
        assert_eq!(pool_use(&h), Some(0.25));
        h[0x10..0x14].copy_from_slice(&2000u32.to_le_bytes());
        assert_eq!(pool_use(&h), None, "more in use than there is: not a pool");
        assert_eq!(pool_use(&[0u8; 0x14]), None);
    }
}
