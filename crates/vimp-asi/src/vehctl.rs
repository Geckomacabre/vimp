//! A vehicle's steering, read and written in the title's own control store (build b99f876b;
//! RVAs from the image's preferred base 0x140000000), as its natives do: under the script lock, the vehicle resolved from its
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

/// The module larp maps the title as (`larp-image-` + the first 16 hex digits of the original
/// exe's BLAKE3): build b99f876b. The base is wherever the loader put it.
const IMAGE: &str = "larp-image-b99f876b74d4a77f.dll";
const LOCK: usize = 0x4B40;
const UNLOCK: usize = 0x4D9_DAB0;
const LOCK_OBJECT: usize = 0xAAD_44E0;
const VEHICLE: usize = 0xD3_5050;
const STORE: usize = 0x4EC_2D10;
const READ: usize = 0x549_43E0;
/// The generic keyed read: `0x4EC2DA0(store, &{f32, tag}, key)`; the value counts when tag is 0
/// (what the throttle, brake and handbrake getters 0x4EC2D60, 0x4EC2F00, 0x4FCF9D0 do).
const READ_KEY: usize = 0x4EC_2DA0;
const WRITE: usize = 0x529_9A50;
const STEERING: u64 = 0x74D5_E091 << 32;
const THROTTLE: u64 = 0xEA01_51DC << 32;
const BRAKE: u64 = 0x0E83_633C << 32;
const HANDBRAKE: u64 = 0x281E_61A5 << 32;
/// Priority, as the game's driver tasks write; [`set`] escalates to lock (0x20000) if asked.
const PRIORITY: u32 = 1;

const PROLOGUES: [(usize, [u8; 16]); 7] = [
    (LOCK, *b"\x41\x57\x41\x56\x56\x57\x55\x53\x48\x83\xec\x28\x8b\x69\x1c\x48"),
    (UNLOCK, *b"\x48\x8b\x01\xff\x49\x10\x75\x2a\x49\xb8\x00\x00\x00\x00\xff\xff"),
    (VEHICLE, *b"\x56\x48\x83\xec\x20\xe8\x76\x22\x70\xff\x48\x85\xc0\x74\x1e\x48"),
    (STORE, *b"\x89\xc8\x25\x00\x00\x3e\x00\x3d\x00\x00\x04\x00\x75\x3a\x81\xe1"),
    (READ, *b"\x56\x57\x53\x48\x83\xec\x30\x48\x89\xcf\x8b\x49\x1c\x48\xbe\x00"),
    (WRITE, *b"\x48\x83\xec\x38\x8b\x44\x24\x60\x4d\x8b\x10\x4c\x8d\x44\x24\x30"),
    (READ_KEY, *b"\x41\x56\x56\x57\x53\x48\x83\xec\x28\x48\x89\xd6\x4c\x89\xc2\x4c"),
];

/// The title image's base in this process, if this build's image is loaded.
pub(crate) fn image_base() -> Option<usize> {
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut std::ffi::c_void;
    }
    let name: Vec<u16> = IMAGE.encode_utf16().chain(Some(0)).collect();
    // SAFETY: a NUL-terminated module name; no reference count is taken.
    let m = unsafe { GetModuleHandleW(name.as_ptr()) };
    (!m.is_null()).then_some(m as usize)
}

/// The title's base when it is the build the addresses are for (checked once), else `None`.
fn base() -> Option<usize> {
    static FOUND: OnceLock<Option<usize>> = OnceLock::new();
    *FOUND.get_or_init(|| {
        let base = image_base().filter(|&base| {
            PROLOGUES.iter().all(|(rva, want)| {
                // SAFETY: the module is mapped; a read of 16 code bytes inside its .text.
                let have = unsafe { std::slice::from_raw_parts((base + rva) as *const u8, 16) };
                have == want
            })
        });
        let ok = base.is_some();
        crate::ffi::log(if ok {
            "vimp: steering: the title's vehicle controls found (owners' steering is sent and replicas' wheels follow it)"
        } else {
            "vimp: steering: this title is not build b99f876b; replicas' wheels follow their turn rate only"
        });
        base
    })
}

type Lock = unsafe extern "C" fn(usize);
type Vehicle = unsafe extern "C" fn(*const [u64; 2]) -> usize;
type Store = unsafe extern "C" fn(u32) -> usize;
type Read = unsafe extern "C" fn(usize) -> f32;
type Write = unsafe extern "C" fn(usize, u64, *const u64, u32, u32) -> u64;
type ReadKey = unsafe extern "C" fn(usize, *mut u64, u64);

/// Runs `f` with the vehicle's object (image base, object), under the script lock; None when the
/// reference is not a vehicle now.
pub(crate) fn with_object<R>(vehicle: [u64; 2], f: impl FnOnce(usize, usize) -> R) -> Option<R> {
    with_resolved(VEHICLE, vehicle, f)
}

/// The ped resolver: reference -> ped object or null (IsA ped), as the ped natives call it.
const PED: usize = 0x526_E340;
const PED_HEAD: [u8; 16] = *b"\x56\x48\x83\xec\x20\xe8\x86\x8f\x1c\xfb\x48\x85\xc0\x74\x1e\x48";

/// As [`with_object`], for a ped.
pub(crate) fn with_ped<R>(ped: [u64; 2], f: impl FnOnce(usize, usize) -> R) -> Option<R> {
    static OK: OnceLock<bool> = OnceLock::new();
    let base = base()?;
    let mut b = [0u8; 16];
    if !*OK.get_or_init(|| crate::look::guarded_read((base + PED) as u64, &mut b) && b == PED_HEAD) {
        return None;
    }
    with_resolved(PED, ped, f)
}

/// Script-lock calls that took longer than [`SLOW_LOCK`] (2026-12-09: a car's fitted-list read under it
/// froze the game 0.5-1 s every 3 s). After [`SLOW_LIMIT`] of them the lock is not taken again this
/// session: callers get None, which they already read as "can't tell here, do as before".
static SLOW_CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static LOCK_OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const SLOW_LOCK: std::time::Duration = std::time::Duration::from_millis(50);
const SLOW_LIMIT: u32 = 3;

fn with_resolved<R>(resolver: usize, entity: [u64; 2], f: impl FnOnce(usize, usize) -> R) -> Option<R> {
    use std::sync::atomic::Ordering;
    if LOCK_OFF.load(Ordering::Relaxed) {
        return None;
    }
    let started = std::time::Instant::now();
    let r = with_resolved_locked(resolver, entity, f);
    let took = started.elapsed();
    if took > SLOW_LOCK {
        let n = SLOW_CALLS.fetch_add(1, Ordering::Relaxed) + 1;
        crate::ffi::log(&format!("vimp: a script-lock call took {} ms (resolver {resolver:#x}; {n} slow)", took.as_millis()));
        if n >= SLOW_LIMIT && !LOCK_OFF.swap(true, Ordering::Relaxed) {
            crate::ffi::log("vimp: script-lock calls turned off for this session: they froze the game");
        }
    }
    r
}

fn with_resolved_locked<R>(resolver: usize, entity: [u64; 2], f: impl FnOnce(usize, usize) -> R) -> Option<R> {
    let base = base()?;
    // SAFETY: the title's functions at the addresses checked above, called as its vehicle natives
    // call them (Win64), from a plugin tick (a script thread); the lock is recursive.
    unsafe {
        let lock: Lock = std::mem::transmute(base + LOCK);
        let unlock: Lock = std::mem::transmute(base + UNLOCK);
        let resolve: Vehicle = std::mem::transmute(base + resolver);
        lock(base + LOCK_OBJECT);
        let object = resolve(&entity);
        let r = (object != 0).then(|| f(base, object));
        unlock(base + LOCK_OBJECT);
        r
    }
}

/// The object's id (what the title's per-object stores and sets are keyed by).
/// # Safety
/// `object` is a live vehicle object (from [`with_object`]).
pub(crate) unsafe fn object_id(object: usize) -> u32 {
    // SAFETY: as documented.
    unsafe { *((object + 0x9C) as *const u32) }
}

/// Runs `f` with the vehicle's control store, under the script lock.
fn with_store<R>(vehicle: [u64; 2], f: impl FnOnce(usize, usize) -> R) -> Option<R> {
    with_object(vehicle, |base, object| {
        // SAFETY: the store lookup checked above, as the vehicle natives call it.
        let store_of: Store = unsafe { std::mem::transmute(base + STORE) };
        let store = unsafe { store_of(object_id(object)) };
        (store != 0).then(|| f(base, store))
    })
    .flatten()
}

/// The vehicle's steering, -1 (right) .. 1 (left) of full lock.
pub fn get(vehicle: [u64; 2]) -> Option<f32> {
    with_store(vehicle, |base, store| {
        // SAFETY: as in `with_store`.
        let read: Read = unsafe { std::mem::transmute(base + READ) };
        unsafe { read(store) }
    })
    .filter(|v| v.is_finite())
}

/// Writes the vehicle's steering for this frame. Whether the store was found.
pub fn set(vehicle: [u64; 2], v: f32, lock: bool) -> bool {
    let value = u64::from(v.clamp(-1.0, 1.0).to_bits());
    with_store(vehicle, |base, store| {
        // SAFETY: as in `with_store`; `value` is the {f32, tag 0} pair the setter reads.
        let write: Write = unsafe { std::mem::transmute(base + WRITE) };
        unsafe { write(store, STEERING, &value, if lock { PRIORITY | 0x20000 } else { PRIORITY }, 0) };
    })
    .is_some()
}

/// The vehicle's throttle (-1 reverse .. 1), brake (0 .. 1) and handbrake (0 .. 1).
pub fn pedals(vehicle: [u64; 2]) -> Option<[f32; 3]> {
    with_store(vehicle, |base, store| {
        // SAFETY: as in `with_store`; the reader fills an {f32, u32 tag} pair.
        let read: ReadKey = unsafe { std::mem::transmute(base + READ_KEY) };
        [THROTTLE, BRAKE, HANDBRAKE].map(|key| {
            let mut out = 0u64;
            unsafe { read(store, &mut out, key) };
            let (v, tag) = (f32::from_bits(out as u32), (out >> 32) as u32);
            if tag == 0 && v.is_finite() { v } else { 0.0 }
        })
    })
}

/// Writes the vehicle's throttle, brake and handbrake for this frame (zeros too, so they hold
/// against anything else). Whether the store was found.
pub fn set_pedals(vehicle: [u64; 2], [throttle, brake, handbrake]: [f32; 3]) -> bool {
    with_store(vehicle, |base, store| {
        // SAFETY: as in `with_store`.
        let write: Write = unsafe { std::mem::transmute(base + WRITE) };
        for (key, v) in [(THROTTLE, throttle.clamp(-1.0, 1.0)), (BRAKE, brake.clamp(0.0, 1.0)), (HANDBRAKE, handbrake.clamp(0.0, 1.0))] {
            let value = u64::from(v.to_bits());
            unsafe { write(store, key, &value, PRIORITY, 0) };
        }
    })
    .is_some()
}
