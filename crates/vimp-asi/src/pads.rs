//! One controller per game, for two games on one PC (`pad` in vimp.ini; `tools\two-games.ps1`
//! sets it). Larp polls XInput slots 0-3 in every game and keyboard input follows the focused
//! window, so with two games both read every pad. After ReVIved-MP's A121 (DerpyLeader): larp.exe
//! imports `XInputGetState` and `XInputSetState` by name from an xinput DLL, so the game's own
//! import slots are pointed at filters that show it only the chosen pad (as slot 0), or none.
//!
//! `pad =` (empty) or `all`: nothing is changed. `none`: no pads (mouse and keyboard only).
//! `1`..`4`: only that controller, shown as the first.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

/// What this game sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pads {
    All,
    None,
    /// This XInput slot (0-3), shown as slot 0.
    Only(u32),
}

impl Pads {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "all" | "any" => Some(Self::All),
            "none" | "0" | "off" | "mnk" | "keyboard" => Some(Self::None),
            n => n.parse::<u32>().ok().filter(|n| (1..=4).contains(n)).map(|n| Self::Only(n - 1)),
        }
    }

    /// The real slot to ask for when the game asks for `slot` (None: not connected).
    pub fn route(self, slot: u32) -> Option<u32> {
        match self {
            Self::All => Some(slot),
            Self::None => None,
            Self::Only(p) => (slot == 0).then_some(p),
        }
    }
}

const NOT_CONNECTED: u32 = 1167;
/// The choice as a number for the filters: 0 all, 1 none, 2.. the slot + 2.
static CHOICE: AtomicU32 = AtomicU32::new(0);
static REAL_GET: AtomicUsize = AtomicUsize::new(0);
static REAL_SET: AtomicUsize = AtomicUsize::new(0);

fn choice() -> Pads {
    match CHOICE.load(Ordering::Relaxed) {
        0 => Pads::All,
        1 => Pads::None,
        n => Pads::Only(n - 2),
    }
}

type XInputFn = unsafe extern "system" fn(u32, *mut core::ffi::c_void) -> u32;

unsafe extern "system" fn get_state(slot: u32, state: *mut core::ffi::c_void) -> u32 {
    let Some(real) = choice().route(slot) else { return NOT_CONNECTED };
    let f = REAL_GET.load(Ordering::Relaxed);
    if f == 0 {
        return NOT_CONNECTED;
    }
    // SAFETY: `f` is the address the import slot held: XInputGetState.
    unsafe { std::mem::transmute::<usize, XInputFn>(f)(real, state) }
}

unsafe extern "system" fn set_state(slot: u32, vibration: *mut core::ffi::c_void) -> u32 {
    let Some(real) = choice().route(slot) else { return NOT_CONNECTED };
    let f = REAL_SET.load(Ordering::Relaxed);
    if f == 0 {
        return NOT_CONNECTED;
    }
    // SAFETY: as above, XInputSetState.
    unsafe { std::mem::transmute::<usize, XInputFn>(f)(real, vibration) }
}

/// Where the import of `func` from a DLL whose name starts with `dll_prefix` (any case) sits in
/// the module at `base`: the address of its slot in the import address table.
///
/// # Safety
/// `base` must be a loaded PE32+ module.
pub unsafe fn import_slot(base: *const u8, dll_prefix: &str, func: &str) -> Option<*mut usize> {
    unsafe {
        let rd32 = |off: usize| (base.add(off) as *const u32).read_unaligned() as usize;
        if (base as *const u16).read_unaligned() != 0x5A4D {
            return None;
        }
        let nt = rd32(0x3C);
        if rd32(nt) != 0x4550 {
            return None;
        }
        // PE32+ optional header at nt+24; the import directory is data directory 1 (at +112+8).
        let opt = nt + 24;
        if (base.add(opt) as *const u16).read_unaligned() != 0x20B {
            return None;
        }
        let imports = rd32(opt + 120);
        if imports == 0 {
            return None;
        }
        let mut d = imports;
        loop {
            let (lookup, name, iat) = (rd32(d), rd32(d + 12), rd32(d + 16));
            if name == 0 {
                return None;
            }
            let dll = std::ffi::CStr::from_ptr(base.add(name).cast()).to_string_lossy().to_ascii_lowercase();
            if dll.starts_with(&dll_prefix.to_ascii_lowercase()) {
                let names = if lookup != 0 { lookup } else { iat };
                let mut i = 0;
                loop {
                    let entry = (base.add(names + i * 8) as *const u64).read_unaligned();
                    if entry == 0 {
                        break;
                    }
                    // Not by ordinal: an RVA of (hint, name).
                    if entry & (1 << 63) == 0 {
                        let f = std::ffi::CStr::from_ptr(base.add(entry as usize + 2).cast());
                        if f.to_bytes() == func.as_bytes() {
                            return Some(base.add(iat + i * 8) as *mut usize);
                        }
                    }
                    i += 1;
                }
            }
            d += 20;
        }
    }
}

/// Points the game's XInput imports at the filters (once; `All` changes nothing). Returns what
/// was done, for the log.
#[cfg(windows)]
pub fn install(p: Pads) -> String {
    use core::ffi::c_void;
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
        fn VirtualProtect(addr: *mut c_void, size: usize, new: u32, old: *mut u32) -> i32;
    }
    if p == Pads::All {
        return "controllers: all (pad = all)".into();
    }
    CHOICE.store(
        match p {
            Pads::All => 0,
            Pads::None => 1,
            Pads::Only(s) => s + 2,
        },
        Ordering::Relaxed,
    );
    // SAFETY: the main module (larp.exe) is a loaded PE32+ image; the slots found are its import
    // table's, made writable for the one write.
    unsafe {
        let base = GetModuleHandleW(std::ptr::null()) as *const u8;
        if base.is_null() {
            return "controllers: no main module; pad setting not applied".into();
        }
        let mut done = Vec::new();
        for (func, real, filter) in [("XInputGetState", &REAL_GET, get_state as XInputFn as usize), ("XInputSetState", &REAL_SET, set_state as XInputFn as usize)] {
            let Some(slot) = import_slot(base, "xinput", func) else { continue };
            if real.load(Ordering::Relaxed) != 0 {
                continue;
            }
            let mut old = 0u32;
            if VirtualProtect(slot.cast(), 8, 0x04, &mut old) == 0 {
                continue;
            }
            real.store(slot.read(), Ordering::Relaxed);
            slot.write(filter);
            VirtualProtect(slot.cast(), 8, old, &mut old);
            done.push(func);
        }
        let what = match p {
            Pads::None => "none (mouse and keyboard only)".to_string(),
            Pads::Only(s) => format!("only controller {}", s + 1),
            Pads::All => unreachable!(),
        };
        if done.is_empty() {
            format!("controllers: {what} asked, but the game's XInput imports were not found; every pad still works")
        } else {
            format!("controllers: {what} ({} filtered)", done.join(", "))
        }
    }
}

#[cfg(not(windows))]
pub fn install(_p: Pads) -> String {
    "controllers: not on Windows".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_and_its_routes() {
        assert_eq!(Pads::parse(""), Some(Pads::All));
        assert_eq!(Pads::parse(" None "), Some(Pads::None));
        assert_eq!(Pads::parse("2"), Some(Pads::Only(1)));
        assert_eq!(Pads::parse("5"), None);
        assert_eq!(Pads::All.route(3), Some(3));
        assert_eq!(Pads::None.route(0), None);
        assert_eq!((Pads::Only(1).route(0), Pads::Only(1).route(1)), (Some(1), None), "the chosen pad is the first, the rest are gone");
    }

    #[cfg(windows)]
    #[test]
    fn imports_are_found_in_a_real_module() {
        unsafe extern "system" {
            fn GetModuleHandleW(name: *const u16) -> *mut core::ffi::c_void;
            fn GetTickCount() -> u32;
        }
        // This test program imports from kernel32 (GetTickCount, above): its slot holds the function.
        let _ = unsafe { GetTickCount() };
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as *const u8;
        let slot = unsafe { import_slot(base, "kernel32", "GetTickCount") }.expect("GetTickCount's import slot");
        assert_ne!(unsafe { slot.read() }, 0);
        assert!(unsafe { import_slot(base, "kernel32", "NoSuchFunction") }.is_none());
        assert!(unsafe { import_slot(base, "nosuchdll", "GetTickCount") }.is_none());
    }
}
