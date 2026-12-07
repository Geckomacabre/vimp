//! Lua values <-> MessagePack values (what events, exports and state bags carry).
//!
//! - A table with keys 1..n is an array, any other table a map.
//! - Vectors (`vector3(...)` and friends) travel as `{__vec = {x, y, z}}` and come back as
//!   vectors in the receiving state.
//! - Functions travel as FiveM's function references, `{__cfx_functionReference = "res:id"}`;
//!   the runtime turns them into callable proxies on the other side.

use mlua::{Function, Lua, Table, Value as LuaValue};
use vimp_proto::Value;

pub const MAX_DEPTH: usize = 24;
pub const FUNCREF: &str = "__cfx_functionReference";
pub const VEC: &str = "__vec";

/// What a function becomes when serialised (None: nil).
pub type FuncOut<'a> = &'a mut dyn FnMut(&Function) -> Option<Value>;
/// What a function reference becomes on arrival.
pub type FuncIn<'a> = &'a mut dyn FnMut(&Lua, &str) -> mlua::Result<LuaValue>;

pub fn lua_to_value(v: &LuaValue, depth: usize) -> mlua::Result<Value> {
    lua_to_value_with(v, depth, &mut |_| None)
}

fn vector_of(t: &Table) -> Option<Value> {
    let mt = t.metatable()?;
    let n: Option<i64> = mt.get("__vimp_vector").ok()?;
    let n = n?;
    let mut comps = Vec::new();
    for k in ["x", "y", "z", "w"].iter().take(n as usize) {
        let c: f64 = t.raw_get(*k).ok()?;
        comps.push(Value::Float(c));
    }
    Some(Value::Map(vec![(Value::str(VEC), Value::Array(comps))]))
}

pub fn lua_to_value_with(v: &LuaValue, depth: usize, funcs: FuncOut) -> mlua::Result<Value> {
    if depth > MAX_DEPTH {
        return Err(mlua::Error::runtime("value nested too deep (or a cycle)"));
    }
    Ok(match v {
        LuaValue::Nil => Value::Nil,
        LuaValue::Boolean(b) => Value::Bool(*b),
        LuaValue::Integer(i) => Value::Int(*i),
        LuaValue::Number(n) => Value::Float(*n),
        LuaValue::String(s) => match s.to_str() {
            Ok(st) => Value::Str(st.to_string()),
            Err(_) => Value::Bin(s.as_bytes().to_vec()),
        },
        LuaValue::Function(f) => funcs(f).unwrap_or(Value::Nil),
        LuaValue::Table(t) => {
            if let Some(vec) = vector_of(t) {
                return Ok(vec);
            }
            let n = t.raw_len();
            let mut count = 0usize;
            let mut entries = Vec::new();
            for pair in t.clone().pairs::<LuaValue, LuaValue>() {
                let (k, val) = pair?;
                count += 1;
                if count > 65_536 {
                    return Err(mlua::Error::runtime("table too large to send"));
                }
                entries.push((k, val));
            }
            if n > 0 && count == n {
                let mut a = Vec::with_capacity(n);
                for i in 1..=n {
                    let x: LuaValue = t.raw_get(i)?;
                    a.push(lua_to_value_with(&x, depth + 1, funcs)?);
                }
                Value::Array(a)
            } else {
                let mut m = Vec::with_capacity(entries.len());
                for (k, val) in entries {
                    let kv = match &k {
                        LuaValue::String(_) | LuaValue::Integer(_) | LuaValue::Number(_) | LuaValue::Boolean(_) => lua_to_value(&k, depth + 1)?,
                        _ => continue,
                    };
                    m.push((kv, lua_to_value_with(&val, depth + 1, funcs)?));
                }
                Value::Map(m)
            }
        }
        // Userdata, threads, light userdata: not sendable.
        _ => Value::Nil,
    })
}

pub fn value_to_lua(lua: &Lua, v: &Value) -> mlua::Result<LuaValue> {
    value_to_lua_with(lua, v, &mut |_, _| Ok(LuaValue::Nil), 0)
}

pub fn value_to_lua_with(lua: &Lua, v: &Value, funcs: FuncIn, depth: usize) -> mlua::Result<LuaValue> {
    if depth > MAX_DEPTH + 8 {
        return Ok(LuaValue::Nil);
    }
    Ok(match v {
        Value::Nil => LuaValue::Nil,
        Value::Bool(b) => LuaValue::Boolean(*b),
        Value::Int(i) => LuaValue::Integer(*i),
        Value::Float(f) => LuaValue::Number(*f),
        Value::Str(s) => LuaValue::String(lua.create_string(s)?),
        Value::Bin(b) => LuaValue::String(lua.create_string(b)?),
        Value::Array(a) => {
            let t = lua.create_table_with_capacity(a.len(), 0)?;
            for (i, x) in a.iter().enumerate() {
                t.raw_set(i + 1, value_to_lua_with(lua, x, funcs, depth + 1)?)?;
            }
            LuaValue::Table(t)
        }
        Value::Map(m) => {
            if m.len() == 1 {
                let (k, x) = &m[0];
                if k.as_str() == Some(FUNCREF)
                    && let Some(r) = x.as_str()
                {
                    return funcs(lua, r);
                }
                if k.as_str() == Some(VEC)
                    && let Value::Array(c) = x
                {
                    let ctor = match c.len() {
                        2 => "vector2",
                        3 => "vector3",
                        _ => "vector4",
                    };
                    if let Ok(f) = lua.globals().get::<Function>(ctor) {
                        let comps: Vec<f64> = c.iter().map(|v| v.as_f64().unwrap_or(0.0)).collect();
                        return f.call::<LuaValue>(mlua::Variadic::from_iter(comps));
                    }
                }
            }
            let t = lua.create_table_with_capacity(0, m.len())?;
            for (k, x) in m {
                let key = match k {
                    Value::Str(s) => LuaValue::String(lua.create_string(s)?),
                    Value::Int(i) => LuaValue::Integer(*i),
                    Value::Float(f) => LuaValue::Number(*f),
                    Value::Bool(b) => LuaValue::Boolean(*b),
                    _ => continue,
                };
                t.raw_set(key, value_to_lua_with(lua, x, funcs, depth + 1)?)?;
            }
            LuaValue::Table(t)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_through_lua() {
        let lua = Lua::new();
        let v = Value::Map(vec![
            (Value::str("name"), Value::str("x")),
            (Value::str("list"), Value::Array(vec![Value::Int(1), Value::Float(2.5), Value::Bool(true)])),
            (Value::Int(7), Value::Nil.clone()),
        ]);
        let l = value_to_lua(&lua, &v).unwrap();
        let back = lua_to_value(&l, 0).unwrap();
        // Nil values vanish from Lua tables, as in FiveM.
        let Value::Map(m) = back else { panic!() };
        assert_eq!(m.len(), 2);
        assert!(m.contains(&(Value::str("list"), Value::Array(vec![Value::Int(1), Value::Float(2.5), Value::Bool(true)]))));
        let arr: LuaValue = lua.load("return {10, 20, 30}").eval().unwrap();
        assert_eq!(lua_to_value(&arr, 0).unwrap(), Value::Array(vec![Value::Int(10), Value::Int(20), Value::Int(30)]));
        let holes: LuaValue = lua.load("return {[1]=1, [3]=3}").eval().unwrap();
        assert!(matches!(lua_to_value(&holes, 0).unwrap(), Value::Map(_)));
        let cyc: LuaValue = lua.load("local t = {} t.t = t return t").eval().unwrap();
        assert!(lua_to_value(&cyc, 0).is_err());
    }
}
