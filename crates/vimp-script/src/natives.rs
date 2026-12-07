//! Natives for client scripts: names, signatures and cell marshalling.
//!
//! GTA VI's natives take and return 8-byte script cells. An entity is two cells (a 16-byte
//! reference), a Vector3 two (x and y packed in the first, z in the second), a float its f32
//! bits, a model key a full 64-bit cell. Script Hook VI's SDK calls a native by name:
//! `0x5649 << 48 | joaat(NAME)`.
//!
//! The table is built at run time from the files Larp's Script Hook VI folder already has
//! (`native-names.txt`: `id rva NAME confidence`, and optionally the SDK's NativeDB
//! `natives.json` for parameter types); nothing from them is compiled in. A short built-in
//! list gives the signatures vimp itself relies on.

use std::collections::HashMap;

use vimp_proto::model::joaat;

/// The SDK's hash for a native name.
pub fn sdk_hash(name: &str) -> u64 {
    (0x5649u64 << 48) | u64::from(joaat(name))
}

/// `GET_ENTITY_COORDS` -> `GetEntityCoords`; `_0xABC` -> `N_0xabc` (FiveM's naming).
pub fn pascal(upper: &str) -> String {
    if let Some(hex) = upper.strip_prefix("_0x").or_else(|| upper.strip_prefix("_0X")) {
        return format!("N_0x{}", hex.to_ascii_lowercase());
    }
    let mut out = String::with_capacity(upper.len());
    for part in upper.split('_').filter(|p| !p.is_empty()) {
        let mut cs = part.chars();
        if let Some(f) = cs.next() {
            out.push(f.to_ascii_uppercase());
            out.extend(cs.map(|c| c.to_ascii_lowercase()));
        }
    }
    out
}

/// Packs x and y into one cell, as GTA VI's Vector3 arguments are.
pub fn pack_xy(x: f32, y: f32) -> u64 {
    u64::from(x.to_bits()) | (u64::from(y.to_bits()) << 32)
}

pub fn f2c(v: f32) -> u64 {
    u64::from(v.to_bits())
}

pub fn c2f(c: u64) -> f32 {
    f32::from_bits(c as u32)
}

/// A Vector3 from its two return cells.
pub fn vec_of(cells: &[u64]) -> [f32; 3] {
    let a = cells.first().copied().unwrap_or(0);
    let b = cells.get(1).copied().unwrap_or(0);
    [c2f(a), c2f(a >> 32), c2f(b)]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arg {
    Int,
    Float,
    Bool,
    Str,
    /// Two cells: an entity reference (Lua passes an integer handle).
    Entity,
    /// Two cells: packed x/y, z (Lua passes a vector3).
    Vec3,
    /// One cell: a pointer (Lua passes a pointer marker or 0).
    Ptr,
    /// One cell: a pointer to an entity reference (DELETE_ENTITY).
    EntityPtr,
}

impl Arg {
    pub fn cells(self) -> usize {
        match self {
            Arg::Entity | Arg::Vec3 => 2,
            _ => 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ret {
    Void,
    Int,
    Float,
    Bool,
    Str,
    Entity,
    Vec3,
    /// A 64-bit model key (as an integer).
    Hash64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sig {
    pub args: Vec<Arg>,
    pub ret: Ret,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Native {
    pub upper: String,
    pub hash: u64,
    pub sig: Option<Sig>,
}

/// The signatures vimp relies on (cell layouts as the title build's handlers read them).
pub fn builtin_sigs() -> Vec<(&'static str, Sig)> {
    use Arg::*;
    let s = |args: &[Arg], ret: Ret| Sig { args: args.to_vec(), ret };
    vec![
        ("PLAYER_PED_ID", s(&[], Ret::Entity)),
        ("GET_PLAYER_PED", s(&[Int], Ret::Entity)),
        ("GET_ENTITY_COORDS", s(&[Entity, Bool], Ret::Vec3)),
        ("SET_ENTITY_COORDS", s(&[Entity, Vec3, Bool, Bool, Bool, Bool, Float], Ret::Void)),
        ("SET_ENTITY_COORDS_NO_OFFSET", s(&[Entity, Vec3, Bool, Bool, Bool, Float], Ret::Void)),
        ("GET_ENTITY_HEADING", s(&[Entity], Ret::Float)),
        ("SET_ENTITY_HEADING", s(&[Entity, Float], Ret::Void)),
        ("GET_ENTITY_ROTATION", s(&[Entity, Int], Ret::Vec3)),
        ("SET_ENTITY_ROTATION", s(&[Entity, Vec3, Int, Bool], Ret::Void)),
        ("SET_ENTITY_VELOCITY", s(&[Entity, Vec3], Ret::Void)),
        ("GET_ENTITY_SPEED", s(&[Entity], Ret::Float)),
        ("GET_ENTITY_FORWARD_VECTOR", s(&[Entity], Ret::Vec3)),
        ("GET_ENTITY_MODEL", s(&[Entity], Ret::Hash64)),
        ("DOES_ENTITY_EXIST", s(&[Entity], Ret::Bool)),
        ("DELETE_ENTITY", s(&[EntityPtr], Ret::Void)),
        ("FREEZE_ENTITY_POSITION", s(&[Entity, Bool], Ret::Void)),
        ("SET_ENTITY_INVINCIBLE", s(&[Entity, Bool], Ret::Void)),
        ("SET_ENTITY_VISIBLE", s(&[Entity, Bool], Ret::Void)),
        ("SET_ENTITY_COLLISION", s(&[Entity, Bool, Bool, Bool], Ret::Void)),
        ("SET_ENTITY_ALPHA", s(&[Entity, Int, Bool], Ret::Void)),
        ("SET_ENTITY_AS_MISSION_ENTITY", s(&[Entity, Bool, Bool], Ret::Void)),
        ("SET_ENTITY_HEALTH", s(&[Entity, Int, Entity, Bool, Bool], Ret::Void)),
        ("GET_ENTITY_HEALTH", s(&[Entity], Ret::Int)),
        ("IS_ENTITY_DEAD", s(&[Entity], Ret::Bool)),
        ("IS_PED_IN_ANY_VEHICLE", s(&[Entity, Bool, Bool, Bool], Ret::Bool)),
        ("GET_VEHICLE_PED_IS_USING", s(&[Entity, Bool], Ret::Entity)),
        ("GET_PED_IN_VEHICLE_SEAT", s(&[Entity, Int], Ret::Entity)),
        ("SET_PED_INTO_VEHICLE", s(&[Entity, Entity, Int], Ret::Void)),
        ("TASK_WARP_PED_INTO_VEHICLE", s(&[Entity, Entity, Int], Ret::Void)),
        ("TASK_STAND_STILL", s(&[Entity, Int], Ret::Void)),
        ("CLEAR_PED_TASKS_IMMEDIATELY", s(&[Entity, Bool, Bool], Ret::Void)),
        ("IS_PED_SPRINTING", s(&[Entity], Ret::Bool)),
        ("IS_PED_RUNNING", s(&[Entity], Ret::Bool)),
        ("IS_PED_WALKING", s(&[Entity], Ret::Bool)),
        ("IS_PED_JUMPING", s(&[Entity], Ret::Bool)),
        ("SET_BLOCKING_OF_NON_TEMPORARY_EVENTS", s(&[Entity, Bool], Ret::Void)),
        ("SET_PED_CAN_RAGDOLL", s(&[Entity, Bool], Ret::Void)),
        ("SET_PED_DESIRED_HEADING", s(&[Entity, Float], Ret::Void)),
        ("SET_PED_MOVE_RATE_OVERRIDE", s(&[Entity, Float], Ret::Void)),
        ("SET_ENTITY_NO_COLLISION_ENTITY", s(&[Entity, Entity, Bool], Ret::Void)),
        ("SET_VEHICLE_FORWARD_SPEED", s(&[Entity, Float, Bool], Ret::Void)),
        ("SET_ENTITY_DYNAMIC", s(&[Entity, Bool], Ret::Void)),
        ("ACTIVATE_PHYSICS", s(&[Entity], Ret::Void)),
        ("GET_GAME_TIMER", s(&[], Ret::Int)),
        ("IS_CONTROL_PRESSED", s(&[Int, Int], Ret::Bool)),
        ("GET_SCREEN_COORD_FROM_WORLD_COORD", s(&[Vec3, Ptr, Ptr], Ret::Bool)),
    ]
}

/// Every native this client can call, by FiveM-style name.
#[derive(Debug, Default, Clone)]
pub struct NativeTable {
    by_pascal: HashMap<String, Native>,
    by_upper: HashMap<String, String>,
}

impl NativeTable {
    pub fn len(&self) -> usize {
        self.by_pascal.len()
    }
    pub fn is_empty(&self) -> bool {
        self.by_pascal.is_empty()
    }

    /// Adds names from `native-names.txt` text (`id rva NAME [confidence]` a line).
    pub fn add_names(&mut self, text: &str) -> usize {
        let mut n = 0;
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let mut it = line.split_whitespace();
            let (Some(_id), Some(_rva), Some(name)) = (it.next(), it.next(), it.next()) else { continue };
            if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                continue;
            }
            self.add(name, None);
            n += 1;
        }
        n
    }

    fn add(&mut self, upper: &str, sig: Option<Sig>) {
        let p = pascal(upper);
        let e = self.by_pascal.entry(p.clone()).or_insert_with(|| Native { upper: upper.to_string(), hash: sdk_hash(upper), sig: None });
        if sig.is_some() {
            e.sig = sig;
        }
        self.by_upper.insert(upper.to_string(), p);
    }

    /// Signatures from the SDK's NativeDB `natives.json` (namespace -> id -> {name, params,
    /// return_type, vi: {cells, retc}}), for names already listed. Returns how many were taken.
    pub fn add_json(&mut self, text: &str) -> usize {
        let Ok(root) = serde_json::from_str::<serde_json::Value>(text) else { return 0 };
        let Some(spaces) = root.as_object() else { return 0 };
        let mut n = 0;
        for ns in spaces.values() {
            let Some(ns) = ns.as_object() else { continue };
            for entry in ns.values() {
                let Some(name) = entry.get("name").and_then(|v| v.as_str()) else { continue };
                let Some(p) = self.by_upper.get(name).cloned() else { continue };
                if let Some(sig) = sig_from_json(entry)
                    && let Some(nat) = self.by_pascal.get_mut(&p)
                    && nat.sig.is_none()
                {
                    nat.sig = Some(sig);
                    n += 1;
                }
            }
        }
        n
    }

    /// The built-in signatures (over anything loaded), for names the table has.
    pub fn add_builtin(&mut self) {
        for (name, sig) in builtin_sigs() {
            if let Some(p) = self.by_upper.get(name).cloned()
                && let Some(nat) = self.by_pascal.get_mut(&p)
            {
                nat.sig = Some(sig);
            }
        }
    }

    pub fn get(&self, pascal_name: &str) -> Option<&Native> {
        self.by_pascal.get(pascal_name)
    }

    pub fn by_upper(&self, upper: &str) -> Option<&Native> {
        self.by_pascal.get(self.by_upper.get(upper)?)
    }

    /// The signature for a hash (an SDK name hash), if the native is listed.
    pub fn sig_of_hash(&self, hash: u64) -> Option<&Sig> {
        self.by_pascal.values().find(|n| n.hash == hash).and_then(|n| n.sig.as_ref())
    }
}

fn arg_of(ty: &str, cells: u64) -> Arg {
    let t = ty.trim();
    let entityish = matches!(t, "Entity" | "Ped" | "Vehicle" | "Object" | "Pickup");
    if cells == 2 && t == "Vector3" {
        return Arg::Vec3;
    }
    if cells == 2 {
        return if entityish || t == "Any" { Arg::Entity } else { Arg::Vec3 };
    }
    match t {
        "float" => Arg::Float,
        "BOOL" | "bool" => Arg::Bool,
        "char*" | "const char*" => Arg::Str,
        _ if t.ends_with('*') => Arg::Ptr,
        _ => Arg::Int,
    }
}

fn sig_from_json(e: &serde_json::Value) -> Option<Sig> {
    let vi = e.get("vi")?;
    let cells: Vec<u64> = vi.get("cells")?.as_array()?.iter().map(|c| c.as_u64().unwrap_or(1)).collect();
    let params = e.get("params").and_then(|p| p.as_array()).cloned().unwrap_or_default();
    if params.len() != cells.len() {
        return None;
    }
    let args = params
        .iter()
        .zip(&cells)
        .map(|(p, c)| arg_of(p.get("type").and_then(|t| t.as_str()).unwrap_or("Any"), *c))
        .collect();
    let retc = vi.get("retc").and_then(|r| r.as_u64()).unwrap_or(0);
    let rt = e.get("return_type").and_then(|r| r.as_str()).unwrap_or("void");
    let ret = match (rt, retc) {
        (_, 0) => Ret::Void,
        ("Vector3", _) => Ret::Vec3,
        ("Entity" | "Ped" | "Vehicle" | "Object" | "Pickup", 2) => Ret::Entity,
        (_, 2) => Ret::Vec3,
        ("float", _) => Ret::Float,
        ("BOOL", _) => Ret::Bool,
        ("char*" | "const char*", _) => Ret::Str,
        _ => Ret::Int,
    };
    Some(Sig { args, ret })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_hashes() {
        assert_eq!(pascal("GET_ENTITY_COORDS"), "GetEntityCoords");
        assert_eq!(pascal("_0x6DB0EED6AECC307E"), "N_0x6db0eed6aecc307e");
        assert_eq!(pascal("VI_GET_SECONDARY_PLAYER_PED"), "ViGetSecondaryPlayerPed");
        assert_eq!(sdk_hash("adder"), (0x5649 << 48) | 0xB779_A091);
        assert_eq!(pack_xy(1.0, 2.0), 0x4000_0000_3F80_0000);
        assert_eq!(vec_of(&[pack_xy(1.0, -2.0), f2c(3.5)]), [1.0, -2.0, 3.5]);
    }

    #[test]
    fn tables_load_names_json_and_builtins() {
        let mut t = NativeTable::default();
        let names = "# id rva name confidence\n6C660BB25792A0F9 0 GET_ENTITY_COORDS verified\n1 2 SOME_THING corroborated\n3 4 bad-name x\n5 6 GET_ENTITY_HEADING x\n";
        assert_eq!(t.add_names(names), 3);
        let json = r#"{"ENTITY": {"0x1": {"name": "SOME_THING", "return_type": "Vector3", "params": [{"type": "Ped", "name": "p"}, {"type": "float", "name": "f"}, {"type": "Any*", "name": "r"}], "vi": {"cells": [2, 1, 1], "retc": 2}}}}"#;
        assert_eq!(t.add_json(json), 1);
        assert_eq!(t.get("SomeThing").unwrap().sig, Some(Sig { args: vec![Arg::Entity, Arg::Float, Arg::Ptr], ret: Ret::Vec3 }));
        t.add_builtin();
        let c = t.get("GetEntityCoords").unwrap();
        assert_eq!(c.hash, sdk_hash("GET_ENTITY_COORDS"));
        assert_eq!(c.sig.as_ref().unwrap().ret, Ret::Vec3);
        assert!(t.get("GetEntityHeading").unwrap().sig.is_some());
        assert!(t.get("Nope").is_none());
        assert!(t.sig_of_hash(sdk_hash("SOME_THING")).is_some());
        // Built-in cell counts match the title's (from the build's handlers).
        for (name, sig) in builtin_sigs() {
            let cells: usize = sig.args.iter().map(|a| a.cells()).sum();
            let expect = match name {
                "SET_ENTITY_COORDS" => 9,
                "SET_ENTITY_COORDS_NO_OFFSET" => 8,
                "SET_ENTITY_ROTATION" => 6,
                "SET_ENTITY_HEALTH" => 7,
                "IS_PED_IN_ANY_VEHICLE" | "SET_PED_INTO_VEHICLE" | "SET_ENTITY_COLLISION" | "SET_ENTITY_NO_COLLISION_ENTITY" => 5,
                _ => cells,
            };
            assert_eq!(cells, expect, "{name}");
        }
    }
}
