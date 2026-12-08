//! A vehicle's steering, read and written in the title's own control store (build b99f876b,
//! image at 0x140000000), as its natives do: under the script lock, the vehicle resolved from its
//! reference, its store from the object's id. Static research of the title's code, not natives.
//!
//! - lock `0x4B40(&0xAAD44E0)` .. unlock `0x4D9DAB0(&0xAAD44E0)` (every vehicle native's frame)
//! - vehicle `0xD35050(&ref)` -> object or null (IsA vehicle)
//! - store `0x4EC2D10(u32 object[+0x9C])` -> store or null
//! - read `0x54943E0(store)` -> steering -1..1 (0 on a frame without a request)
//! - write `0x5299A50(store, 0x74D5E091 << 32, &{f32, 0}, flags, 0)`: one request this frame;
//!   flags 1 is the priority the game's own driver tasks use.
//!
//! Each function's first 16 bytes are checked once; on any mismatch nothing is called.

use std::sync::OnceLock;

const BASE: usize = 0x1_4000_0000;
const LOCK: usize = 0x4B40;
const UNLOCK: usize = 0x4D9_DAB0;
const LOCK_OBJECT: usize = 0xAAD_44E0;
const VEHICLE: usize = 0xD3_5050;
const STORE: usize = 0x4EC_2D10;
const READ: usize = 0x549_43E0;
const WRITE: usize = 0x529_9A50;
const STEERING: u64 = 0x74D5_E091 << 32;
/// Priority, as the game's driver tasks write; [`set`] escalates to lock (0x20000) if asked.
const PRIORITY: u32 = 1;

const PROLOGUES: [(usize, [u8; 16]); 6] = [
    (LOCK, *b"\x41\x57\x41\x56\x56\x57\x55\x53\x48\x83\xec\x28\x8b\x69\x1c\x48"),
    (UNLOCK, *b"\x48\x8b\x01\xff\x49\x10\x75\x2a\x49\xb8\x00\x00\x00\x00\xff\xff"),
    (VEHICLE, *b"\x56\x48\x83\xec\x20\xe8\x76\x22\x70\xff\x48\x85\xc0\x74\x1e\x48"),
    (STORE, *b"\x89\xc8\x25\x00\x00\x3e\x00\x3d\x00\x00\x04\x00\x75\x3a\x81\xe1"),
    (READ, *b"\x56\x57\x53\x48\x83\xec\x30\x48\x89\xcf\x8b\x49\x1c\x48\xbe\x00"),
    (WRITE, *b"\x48\x83\xec\x38\x8b\x44\x24\x60\x4d\x8b\x10\x4c\x8d\x44\x24\x30"),
];

/// Whether this title is the build the addresses are for (checked once).
fn usable() -> bool {
    static OK: OnceLock<bool> = OnceLock::new();
    *OK.get_or_init(|| {
        let ok = PROLOGUES.iter().all(|(rva, want)| {
            // SAFETY: the title's image is mapped at BASE in this process (larp loads it there); a
            // read of 16 code bytes inside its .text.
            let have = unsafe { std::slice::from_raw_parts((BASE + rva) as *const u8, 16) };
            have == want
        });
        crate::ffi::log(if ok {
            "vimp: steering: the title's vehicle controls found (owners' steering is sent and replicas' wheels follow it)"
        } else {
            "vimp: steering: this title is not build b99f876b; replicas' wheels follow their turn rate only"
        });
        ok
    })
}

type Lock = unsafe extern "C" fn(usize);
type Vehicle = unsafe extern "C" fn(*const [u64; 2]) -> usize;
type Store = unsafe extern "C" fn(u32) -> usize;
type Read = unsafe extern "C" fn(usize) -> f32;
type Write = unsafe extern "C" fn(usize, u64, *const u64, u32, u32) -> u64;

/// Runs `f` with the vehicle's control store, under the script lock.
fn with_store<R>(vehicle: [u64; 2], f: impl FnOnce(usize) -> R) -> Option<R> {
    if !usable() {
        return None;
    }
    // SAFETY: the title's functions at the addresses checked above, called as its vehicle natives
    // call them (Win64), from a plugin tick (a script thread); the lock is recursive.
    unsafe {
        let lock: Lock = std::mem::transmute(BASE + LOCK);
        let unlock: Lock = std::mem::transmute(BASE + UNLOCK);
        let resolve: Vehicle = std::mem::transmute(BASE + VEHICLE);
        let store_of: Store = std::mem::transmute(BASE + STORE);
        lock(BASE + LOCK_OBJECT);
        let object = resolve(&vehicle);
        let store = if object == 0 { 0 } else { store_of(*((object + 0x9C) as *const u32)) };
        let r = (store != 0).then(|| f(store));
        unlock(BASE + LOCK_OBJECT);
        r
    }
}

/// The vehicle's steering, -1 (right) .. 1 (left) of full lock.
pub fn get(vehicle: [u64; 2]) -> Option<f32> {
    with_store(vehicle, |store| {
        // SAFETY: as in `with_store`.
        let read: Read = unsafe { std::mem::transmute(BASE + READ) };
        unsafe { read(store) }
    })
    .filter(|v| v.is_finite())
}

/// Writes the vehicle's steering for this frame. Whether the store was found.
pub fn set(vehicle: [u64; 2], v: f32, lock: bool) -> bool {
    let value = u64::from(v.clamp(-1.0, 1.0).to_bits());
    with_store(vehicle, |store| {
        // SAFETY: as in `with_store`; `value` is the {f32, tag 0} pair the setter reads.
        let write: Write = unsafe { std::mem::transmute(BASE + WRITE) };
        unsafe { write(store, STEERING, &value, if lock { PRIORITY | 0x20000 } else { PRIORITY }, 0) };
    })
    .is_some()
}
