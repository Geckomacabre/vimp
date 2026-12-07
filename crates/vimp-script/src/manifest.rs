//! `fxmanifest.lua` (and the older `__resource.lua`): run in a sandbox where every unknown
//! name is a directive collector, as FiveM does it. `client_script 'a.lua'`,
//! `client_scripts { 'a.lua', 'b/*.lua' }`, `resource_type 'map' { gameTypes = {...} }` and
//! plain Lua (locals, loops) all work.

use mlua::{Lua, LuaOptions, StdLib, Value as LuaValue};
use vimp_proto::Value;

use crate::convert::lua_to_value;

/// The games vimp runs resources for.
pub const GAMES: [&str; 2] = ["gta6", "common"];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Manifest {
    /// Every directive in order: (normalised key, value). A value is a string or a list;
    /// a directive's extra table (`resource_type 'x' { ... }`) is stored as `<key>_extra`.
    pub entries: Vec<(String, Value)>,
}

/// FiveM's plural directives are the singular ones.
pub fn normalise_key(key: &str) -> String {
    match key {
        "client_scripts" => "client_script",
        "server_scripts" => "server_script",
        "shared_scripts" => "shared_script",
        "files" => "file",
        "dependencies" => "dependency",
        "exports" => "export",
        "server_exports" => "server_export",
        "games" => "game",
        "data_files" => "data_file",
        k => k,
    }
    .to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestError(pub String);

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Manifest {
    pub fn parse(source: &str, chunk_name: &str) -> Result<Self, ManifestError> {
        let lua = Lua::new_with(StdLib::STRING | StdLib::TABLE | StdLib::MATH, LuaOptions::default()).map_err(|e| ManifestError(e.to_string()))?;
        let entries = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(String, Value)>::new()));
        let run = || -> mlua::Result<()> {
            let env = lua.create_table()?;
            for lib in ["string", "table", "math"] {
                env.set(lib, lua.globals().get::<LuaValue>(lib)?)?;
            }
            for f in ["pairs", "ipairs", "type", "tostring", "tonumber", "select", "next"] {
                env.set(f, lua.globals().get::<LuaValue>(f)?)?;
            }
            let meta = lua.create_table()?;
            let sink = entries.clone();
            let index = lua.create_function(move |lua, (_t, key): (LuaValue, String)| {
                let sink = sink.clone();
                let key = normalise_key(&key);
                // `key(value)` records; it returns a function taking an extra table.
                let collector = lua.create_function(move |lua, v: LuaValue| {
                    sink.borrow_mut().push((key.clone(), lua_to_value(&v, 0).unwrap_or(Value::Nil)));
                    let sink2 = sink.clone();
                    let key2 = format!("{key}_extra");
                    lua.create_function(move |_, extra: LuaValue| {
                        sink2.borrow_mut().push((key2.clone(), lua_to_value(&extra, 0).unwrap_or(Value::Nil)));
                        Ok(())
                    })
                })?;
                Ok(collector)
            })?;
            meta.set("__index", index)?;
            env.set_metatable(Some(meta))?;
            // A manifest that loops forever is stopped.
            let n = std::cell::Cell::new(0u32);
            lua.set_hook(mlua::HookTriggers::new().every_nth_instruction(10_000), move |_, _| {
                n.set(n.get() + 1);
                if n.get() > 200 { Err(mlua::Error::runtime("manifest runs too long")) } else { Ok(mlua::VmState::Continue) }
            })?;
            lua.load(source).set_name(format!("@{chunk_name}")).set_environment(env).exec()
        };
        run().map_err(|e| ManifestError(format!("{chunk_name}: {e}")))?;
        let entries = entries.borrow().clone();
        Ok(Self { entries })
    }

    /// Every string under `key` (lists flattened), in order.
    pub fn values(&self, key: &str) -> Vec<String> {
        let mut out = Vec::new();
        for (k, v) in &self.entries {
            if k != key {
                continue;
            }
            match v {
                Value::Str(s) => out.push(s.clone()),
                Value::Array(a) => out.extend(a.iter().filter_map(|x| x.as_str().map(str::to_string))),
                Value::Map(m) => out.extend(m.iter().filter_map(|(_, x)| x.as_str().map(str::to_string))),
                Value::Int(i) => out.push(i.to_string()),
                Value::Float(f) => out.push(f.to_string()),
                Value::Bool(b) => out.push(b.to_string()),
                _ => {}
            }
        }
        out
    }

    pub fn first(&self, key: &str) -> Option<String> {
        self.values(key).into_iter().next()
    }

    pub fn extra(&self, key: &str) -> Option<&Value> {
        let k = format!("{key}_extra");
        self.entries.iter().find(|(e, _)| *e == k).map(|(_, v)| v)
    }

    /// Does this resource run on GTA VI (`game 'gta6'` or `'common'`)? A manifest without
    /// `game` is taken as written for us.
    pub fn for_this_game(&self) -> bool {
        let games = self.values("game");
        games.is_empty() || games.iter().any(|g| GAMES.contains(&g.as_str()))
    }
}

/// Glob match over `/`-separated paths: `*` within a segment, `**` across, `?` one char.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    fn go(p: &[u8], s: &[u8]) -> bool {
        match p.split_first() {
            None => s.is_empty(),
            Some((b'*', rest)) if rest.first() == Some(&b'*') => {
                let rest = &rest[1..];
                let rest = rest.strip_prefix(b"/").unwrap_or(rest);
                (0..=s.len()).any(|i| go(rest, &s[i..]))
            }
            Some((b'*', rest)) => {
                let mut i = 0;
                loop {
                    if go(rest, &s[i..]) {
                        return true;
                    }
                    if i >= s.len() || s[i] == b'/' {
                        return false;
                    }
                    i += 1;
                }
            }
            Some((b'?', rest)) => !s.is_empty() && s[0] != b'/' && go(rest, &s[1..]),
            Some((c, rest)) => s.first() == Some(c) && go(rest, &s[1..]),
        }
    }
    let p = pattern.replace('\\', "/");
    let s = path.replace('\\', "/");
    go(p.trim_start_matches("./").as_bytes(), s.as_bytes())
}

/// The files of `all` that `patterns` name, in pattern order, each once. A pattern without
/// wildcards is kept even if missing (so the error names it).
pub fn resolve(patterns: &[String], all: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in patterns {
        if p.starts_with('@') {
            out.push(p.clone());
            continue;
        }
        if !p.contains(['*', '?']) {
            let n = p.replace('\\', "/");
            let n = n.trim_start_matches("./").to_string();
            if !out.contains(&n) {
                out.push(n);
            }
            continue;
        }
        let mut hits: Vec<&String> = all.iter().filter(|f| glob_match(p, f)).collect();
        hits.sort();
        for h in hits {
            if !out.contains(h) {
                out.push(h.clone());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fivem_manifests() {
        let src = r#"
            fx_version 'cerulean'
            game 'gta6'
            author 'someone'
            lua54 'yes'
            client_scripts { 'client/main.lua', 'client/*.lua' }
            server_script 'server.lua'
            shared_script 'config.lua'
            files { 'html/index.html' }
            dependencies { 'chat', 'spawnmanager' }
            resource_type 'gametype' { name = 'Freeroam' }
            local extra = 'more.lua'
            for i = 1, 2 do client_script ('n' .. i .. '.lua') end
            ui_page 'html/index.html'
        "#;
        let m = Manifest::parse(src, "test/fxmanifest.lua").unwrap();
        assert_eq!(m.first("fx_version").as_deref(), Some("cerulean"));
        assert_eq!(m.values("client_script"), ["client/main.lua", "client/*.lua", "n1.lua", "n2.lua"]);
        assert_eq!(m.values("dependency"), ["chat", "spawnmanager"]);
        assert_eq!(m.values("file"), ["html/index.html"]);
        assert_eq!(m.extra("resource_type").and_then(|v| v.get("name")).and_then(|v| v.as_str()), Some("Freeroam"));
        assert!(m.for_this_game());
        let gta5 = Manifest::parse("game 'gta5'", "x").unwrap();
        assert!(!gta5.for_this_game());
        assert!(Manifest::parse("game {'gta5','gta6'}", "x").unwrap().for_this_game());
    }

    #[test]
    fn bad_manifests_are_errors() {
        assert!(Manifest::parse("client_script(", "x").is_err());
        assert!(Manifest::parse("while true do end", "x").unwrap_err().0.contains("too long"));
        assert!(Manifest::parse("os.exit()", "x").is_err(), "no os library");
    }

    #[test]
    fn globs() {
        assert!(glob_match("client/*.lua", "client/a.lua"));
        assert!(!glob_match("client/*.lua", "client/sub/a.lua"));
        assert!(glob_match("client/**.lua", "client/sub/a.lua"));
        assert!(glob_match("html/**", "html/x/y.png"));
        assert!(glob_match("html/**/*.js", "html/a/b/c.js"));
        assert!(glob_match("?.lua", "a.lua"));
        let all: Vec<String> = ["c/b.lua", "c/a.lua", "s.lua"].iter().map(|s| s.to_string()).collect();
        assert_eq!(resolve(&["s.lua".into(), "c/*.lua".into(), "c/a.lua".into()], &all), ["s.lua", "c/a.lua", "c/b.lua"]);
    }
}
