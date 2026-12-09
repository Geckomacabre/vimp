//! The two tables a plugin gets on Larp: Script Hook VI's SDK table (`shvi_api`, ABI 1.8, given
//! to `shvi_plugin_load`) and Larp's own (`LarpApi`, version 4, given to `larp_set_host`).
//! Layouts as Larp defines them (crates/larp-hle/src/shvi/sdk.rs and shvi.rs); fields are only
//! ever added at the end, so a larger `size` is fine and a smaller one is refused.

use std::ffi::{CString, c_char, c_void};
use std::sync::atomic::{AtomicPtr, Ordering};

pub type ScriptFn = unsafe extern "C" fn(*mut c_void);
pub type KeyFn = unsafe extern "C" fn(u32, i32, *mut c_void);

#[repr(C)]
pub struct Api {
    pub size: u32,
    pub abi_major: u16,
    pub abi_minor: u16,
    // 1.0
    pub log: unsafe extern "C" fn(*const c_char),
    pub game_name: unsafe extern "C" fn() -> *const c_char,
    pub game_build: unsafe extern "C" fn() -> u32,
    pub is_blocked: unsafe extern "C" fn() -> i32,
    pub script_register: unsafe extern "C" fn(*mut c_void, Option<ScriptFn>, *mut c_void) -> i32,
    pub module_unregister: unsafe extern "C" fn(*mut c_void),
    pub script_wait: unsafe extern "C" fn(u32),
    pub native_init: unsafe extern "C" fn(u64),
    pub native_push64: unsafe extern "C" fn(u64),
    pub native_call: unsafe extern "C" fn() -> *mut u64,
    pub global_ptr: unsafe extern "C" fn(i32) -> *mut u64,
    pub keyboard_register: unsafe extern "C" fn(Option<KeyFn>, *mut c_void) -> i32,
    // 1.1
    pub tick_register: unsafe extern "C" fn(*mut c_void, Option<ScriptFn>, *mut c_void) -> i32,
    // 1.2
    pub world_get_all: unsafe extern "C" fn(u32, *mut [u64; 2], i32) -> i32,
    pub entity_ptr: unsafe extern "C" fn(*const [u64; 2]) -> *mut c_void,
    // 1.3
    pub static_ptr: unsafe extern "C" fn(u32, u32, u32) -> *mut c_void,
    // 1.4
    pub present_register: unsafe extern "C" fn(*const c_void, *mut c_void) -> i32,
    pub present_unregister: unsafe extern "C" fn(*const c_void, *mut c_void) -> i32,
    // 1.5
    pub native_exists: unsafe extern "C" fn(u64) -> i32,
}

/// The size of the part of [`Api`] vimp uses (through `native_exists`, ABI 1.5).
pub const API_MIN_SIZE: u32 = std::mem::size_of::<Api>() as u32;

#[repr(C)]
pub struct LarpApi {
    pub version: u32,
    pub size: u32,
    pub menu_show: unsafe extern "C" fn(*const u8, u32, i32),
    pub menu_hide: unsafe extern "C" fn(),
    pub hud_show: unsafe extern "C" fn(*const u8, u32),
    pub hud_hide: unsafe extern "C" fn(),
    pub hold_input: unsafe extern "C" fn(i32),
    pub pad_buttons: unsafe extern "C" fn() -> u32,
    // 2
    pub script_call: unsafe extern "C" fn(u32, u32, *const u64, u32, *mut u64, u32, *mut u64) -> i32,
    pub script_unpin: unsafe extern "C" fn(u64) -> i32,
    // 3
    pub pad_press: unsafe extern "C" fn(u32),
    // 4
    pub pad_axes: unsafe extern "C" fn(*mut f32),
    pub pad_hold: unsafe extern "C" fn(u32, u32),
    // 5
    pub hold_keys: unsafe extern "C" fn(i32),
}

/// The size of the part of [`LarpApi`] vimp needs (version 2: through `script_unpin`); later
/// slots are used only when the table is large enough to hold them.
pub const LARP_MIN_SIZE: u32 = std::mem::offset_of!(LarpApi, pad_press) as u32;

impl LarpApi {
    /// Version 5's `hold_keys`, if this Larp has it.
    pub fn hold_keys_fn(&self) -> Option<unsafe extern "C" fn(i32)> {
        (self.version >= 5 && self.size as usize >= std::mem::offset_of!(LarpApi, hold_keys) + std::mem::size_of::<usize>()).then_some(self.hold_keys)
    }
}

pub const SCRIPT_OK: i32 = 0;
pub const SCRIPT_NOT_READY: i32 = -1;

static API: AtomicPtr<Api> = AtomicPtr::new(std::ptr::null_mut());
static LARP: AtomicPtr<LarpApi> = AtomicPtr::new(std::ptr::null_mut());

pub fn set_api(p: *const Api) {
    API.store(p as *mut Api, Ordering::Release);
}

pub fn set_larp(p: *const LarpApi) {
    LARP.store(p as *mut LarpApi, Ordering::Release);
}

pub fn api() -> Option<&'static Api> {
    // SAFETY: the host's static table, kept for the process's life.
    unsafe { API.load(Ordering::Acquire).as_ref() }
}

pub fn larp() -> Option<&'static LarpApi> {
    // SAFETY: as api().
    unsafe { LARP.load(Ordering::Acquire).as_ref() }
}

/// A line in Larp's log (`shvi_plugin` target).
pub fn log(s: &str) {
    if let Some(a) = api() {
        let c = CString::new(s.replace('\0', " ")).unwrap_or_default();
        // SAFETY: a NUL-terminated string for the host's log.
        unsafe { (a.log)(c.as_ptr()) };
    }
}

/// Calls a native (SDK name hash or id) with raw cells; the first four return cells.
pub fn call(hash: u64, args: &[u64]) -> [u64; 4] {
    let Some(a) = api() else { return [0; 4] };
    // The host's call context holds 32 argument cells.
    let args = &args[..args.len().min(32)];
    // SAFETY: the host's call building, from its script thread (vimp calls only from its
    // script fiber and tick); the return buffer has 16 cells.
    unsafe {
        (a.native_init)(hash);
        for &v in args {
            (a.native_push64)(v);
        }
        let r = (a.native_call)();
        if r.is_null() {
            return [0; 4];
        }
        [*r, *r.add(1), *r.add(2), *r.add(3)]
    }
}

/// `SHVI_E_UNSUPPORTED`: the host cannot list that kind (Larp before its pool walk).
pub const SHVI_E_UNSUPPORTED: i32 = -4;
/// `SHVI_ENTITY_PED` / `SHVI_ENTITY_VEHICLE`.
pub const SHVI_ENTITY_PED: u32 = 0;
pub const SHVI_ENTITY_VEHICLE: u32 = 1;
pub const SHVI_ENTITY_OBJECT: u32 = 2;

/// `world_get_all(kind, out, out.len())` (ABI 1.2): fills up to `out.len()` references to the live
/// entities of `kind` and returns how many live (may be more), or a negative `SHVI_E_*` status.
/// Script callbacks only, as natives.
pub fn world_get_all(kind: u32, out: &mut [[u64; 2]]) -> i32 {
    let Some(a) = api() else { return SHVI_E_UNSUPPORTED };
    let max = i32::try_from(out.len()).unwrap_or(i32::MAX);
    let p = if out.is_empty() { std::ptr::null_mut() } else { out.as_mut_ptr() };
    // SAFETY: the host's call, `max` cells of ours; from vimp's script fiber and tick only.
    unsafe { (a.world_get_all)(kind, p, max) }
}

pub fn exists(hash: u64) -> bool {
    // SAFETY: the host's lookup.
    api().is_some_and(|a| unsafe { (a.native_exists)(hash) } != 0)
}

/// Gives the frame back to the game for at least `ms`.
pub fn wait(ms: u32) {
    if let Some(a) = api() {
        // SAFETY: called from vimp's script fiber only.
        unsafe { (a.script_wait)(ms) };
    }
}

/// VI Menu's `vimenu_menu_open() -> int` (non-zero while its menu is open), if VI Menu is loaded
/// and exports it: the point key does nothing while it is open.
pub fn vimenu_menu_open() -> Option<unsafe extern "C" fn() -> i32> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    let name: Vec<u16> = "vimenu.asi".encode_utf16().chain(Some(0)).collect();
    // SAFETY: a NUL-terminated module name; no reference count is taken.
    let m = unsafe { GetModuleHandleW(name.as_ptr()) };
    if m.is_null() {
        return None;
    }
    // SAFETY: a loaded module and a NUL-terminated export name.
    let f = unsafe { GetProcAddress(m, c"vimenu_menu_open".as_ptr()) };
    // SAFETY: the export's documented signature.
    (!f.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> i32>(f) })
}
