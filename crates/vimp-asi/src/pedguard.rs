//! Ped commands that crash on a ped missing one of its parts (build b99f876b; RVAs from the
//! image's preferred base 0x140000000). Found by ReVIved-MP (DerpyLeader): the game keeps far
//! pedestrians in a simplified form without some components, and a few commands look a component
//! up and use it without checking it is there. Each such component is looked up first here with
//! the title's own lookup (by the ped object's id at +0x9C); without it the command is not made.
//!
//! - HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY on a ped reads the component of lookup RVA 0x4F03110.
//! - CLEAR_PED_TASKS_IMMEDIATELY reads the component of lookup RVA 0x4E59150.
//! - The ped's task part is found by lookup RVA 0x4DA10F0 (queries about targets read it); the
//!   title's task-giving code reads those of 0x4E371C0 and 0x4EF6280 unchecked.
//! - Setting a ped's health (CPed::SetHealth at RVA 0x191D9B0) looks up its health part with
//!   RVA 0x5049640 and, when there is none, asks RVA 0x1A61C00 for one and uses the answer
//!   unchecked (ReVIved-MP's A112: a kill applied to a far ped took the game down). That lookup
//!   reads the type from the id itself (bits 17-21), so it is called as the others are.
//! - TASK_KNOCKED_OUT reads the task part (above) unchecked (ReVIved-MP's A112).
//! - The outfit capture (`_0xB50C7619AE6B8700`) reads the clothing part of lookup RVA 0x50A16E0
//!   unchecked (its count at +0x154): a ped without it takes the game down (ReVIved-MP's A126).

use std::sync::OnceLock;

/// A component lookup: its address and its first 16 bytes (ped ids only; the jump differs).
pub struct Part {
    rva: usize,
    head: [u8; 16],
    ok: OnceLock<bool>,
}

pub static DAMAGE: Part = Part { rva: 0x4F0_3110, head: *b"\x89\xc8\x25\x00\x00\x3e\x00\x3d\x00\x00\x06\x00\x75\x23\x81\xe1", ok: OnceLock::new() };
pub static CLEAR_TASKS: Part = Part { rva: 0x4E5_9150, head: *b"\x89\xc8\x25\x00\x00\x3e\x00\x3d\x00\x00\x06\x00\x75\x3a\x81\xe1", ok: OnceLock::new() };
pub static TASKS: Part = Part { rva: 0x4DA_10F0, head: *b"\x89\xc8\x25\x00\x00\x3e\x00\x3d\x00\x00\x06\x00\x75\x3a\x81\xe1", ok: OnceLock::new() };
pub static TASK_GIVE_A: Part = Part { rva: 0x4E3_71C0, head: *b"\x89\xc8\x25\x00\x00\x3e\x00\x3d\x00\x00\x06\x00\x75\x34\x81\xe1", ok: OnceLock::new() };
pub static CLOTHING: Part = Part { rva: 0x50A_16E0, head: *b"\x89\xc8\x25\x00\x00\x3e\x00\x3d\x00\x00\x06\x00\x75\x34\x81\xe1", ok: OnceLock::new() };
pub static HEALTH: Part = Part { rva: 0x504_9640, head: *b"\xb8\x11\x05\x00\x00\x48\x8d\x15\x64\x5d\xb7\x05\xc4\xe2\x78\xf7", ok: OnceLock::new() };
pub static TASK_GIVE_B: Part = Part { rva: 0x4EF_6280, head: *b"\x89\xc8\x25\x00\x00\x3e\x00\x3d\x00\x00\x06\x00\x75\x3a\x81\xe1", ok: OnceLock::new() };

/// A ped's object id is a ped's (the type bits these lookups test).
pub fn is_ped_id(id: u32) -> bool {
    id & 0x3E_0000 == 0x6_0000
}

/// Whether `ped` has the part (None: not a ped now, or not this build: ask as before).
pub fn has(ped: [u64; 2], part: &Part) -> Option<bool> {
    crate::vehctl::with_ped(ped, |base, object| {
        let ok = *part.ok.get_or_init(|| {
            let mut b = [0u8; 16];
            crate::look::guarded_read((base + part.rva) as u64, &mut b) && b == part.head
        });
        // SAFETY: a live ped object under the script lock (`with_ped`).
        let id = unsafe { crate::vehctl::object_id(object) };
        if !ok || !is_ped_id(id) {
            return None;
        }
        // SAFETY: the title's lookup (bytes checked) with a ped id, as its ped commands call it.
        let comp = unsafe {
            let lookup: unsafe extern "C" fn(u32) -> u64 = std::mem::transmute(base + part.rva);
            lookup(id)
        };
        Some(comp != 0)
    })
    .flatten()
}

#[cfg(test)]
mod tests {
    #[test]
    fn ped_ids_by_type_bits() {
        assert!(super::is_ped_id(0x6_1234));
        assert!(!super::is_ped_id(0x4_1234), "a vehicle's");
        assert!(!super::is_ped_id(0));
    }
}
