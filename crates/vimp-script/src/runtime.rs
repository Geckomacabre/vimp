//! The script runtime: resources (each its own Lua 5.4 state, as in FiveM), their lifecycle,
//! events, exports, commands, state bag handlers, NUI-lite pages and natives.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::time::{Duration, Instant};

use mlua::{Function, Lua, LuaOptions, MultiValue, RegistryKey, StdLib, Table, Value as LuaValue, Variadic};
use vimp_proto::model::{joaat, parse_model};
use vimp_proto::{BagId, Value, file_hash};

use crate::convert::{FUNCREF, lua_to_value, lua_to_value_with, value_to_lua_with};
use crate::files::Files;
use crate::manifest::{Manifest, resolve};
use crate::natives::{Arg, NativeTable, Ret, Sig, c2f, f2c, pack_xy, vec_of};

const PRELUDE: &str = include_str!("prelude.lua");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Server,
    Client,
}

/// What the runtime needs from the side it runs on.
pub trait Host {
    fn side(&self) -> Side;
    fn now_ms(&self) -> u64;
    fn print(&self, resource: &str, text: &str);
    /// Server: TriggerClientEvent (`target` a player id, -1 everyone). Client: TriggerServerEvent.
    fn net_event(&self, target: i64, name: &str, payload: Vec<u8>);
    fn bag_get(&self, bag: BagId, key: &str) -> Option<Value>;
    /// Err: not allowed (a client setting the global bag, ...).
    fn bag_set(&self, bag: BagId, key: &str, value: Value, replicated: bool) -> Result<(), String>;
    /// Side-specific globals (GetPlayers, CreateVehicle, PlayerPedId...): their names.
    fn functions(&self) -> Vec<&'static str>;
    fn call(&self, name: &str, args: Vec<Value>, resource: &str) -> Result<Vec<Value>, String>;
    /// The local player's server id (client).
    fn local_player(&self) -> u16 {
        0
    }
    /// May `source` (0: the console) run a restricted command?
    fn ace_allowed(&self, source: i64, _object: &str) -> bool {
        source == 0
    }
    fn natives(&self) -> Option<Rc<NativeTable>> {
        None
    }
    fn invoke(&self, _hash: u64, _cells: &[u64]) -> [u64; 4] {
        [0; 4]
    }
    fn entity_ref(&self, _handle: i64) -> Option<[u64; 2]> {
        None
    }
    fn entity_handle(&self, _r: [u64; 2]) -> i64 {
        0
    }
    fn net_id_of(&self, handle: i64) -> i64 {
        handle
    }
    fn entity_of_net(&self, net: i64) -> i64 {
        net
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResState {
    Stopped,
    Starting,
    Started,
    Stopping,
}

impl ResState {
    pub fn name(self) -> &'static str {
        match self {
            ResState::Stopped => "stopped",
            ResState::Starting => "starting",
            ResState::Started => "started",
            ResState::Stopping => "stopping",
        }
    }
}

struct Def {
    files: Rc<dyn Files>,
    manifest: Manifest,
    state: ResState,
}

struct Res {
    name: String,
    lua: Lua,
    refs: RefCell<HashMap<u64, RegistryKey>>,
    next_ref: Cell<u64>,
}

struct Command {
    resource: String,
    key: RegistryKey,
    restricted: bool,
}

/// What `playerConnecting` handlers said about a player.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Deferral {
    pub deferred: bool,
    /// done(): Some("") allows, Some(reason) refuses.
    pub done: Option<String>,
    pub kick: Option<String>,
    pub message: String,
    /// setKickReason: used if a handler cancels the event.
    pub reason: String,
}

/// A NUI-lite page's state.
#[derive(Debug, Clone, Default)]
pub struct Page {
    pub text: Option<String>,
    pub focus: bool,
}

struct Inner {
    host: Rc<dyn Host>,
    side: Side,
    defs: RefCell<BTreeMap<String, Def>>,
    /// Started resources, in start order.
    running: RefCell<Vec<Rc<Res>>>,
    exports: RefCell<HashMap<(String, String), RegistryKey>>,
    commands: RefCell<BTreeMap<String, Command>>,
    cancel: Cell<bool>,
    /// Whether the last event dispatched (TriggerEvent) was cancelled: WasEventCanceled after it.
    last_canceled: Cell<bool>,
    deferrals: RefCell<HashMap<u16, Deferral>>,
    /// Starts and stops asked for from scripts, done between calls.
    queued: RefCell<Vec<(bool, String)>>,
    /// Resources whose client files changed (started or stopped), for the server to announce.
    changes: RefCell<Vec<(bool, String)>>,
    invoking: RefCell<Vec<String>>,
    pages: RefCell<BTreeMap<String, Page>>,
    nui_inbox: RefCell<Vec<(String, Value)>>,
    /// When the outermost call into Lua began (the watchdog's clock).
    entered: Cell<Option<Instant>>,
    depth: Cell<u32>,
    watchdog: Cell<Duration>,
}

/// The script runtime of one side. Cheap to clone (shared).
#[derive(Clone)]
pub struct Runtime {
    inner: Rc<Inner>,
}

type R<T> = mlua::Result<T>;

fn lua_err(e: impl std::fmt::Display) -> mlua::Error {
    mlua::Error::runtime(e.to_string())
}

impl Runtime {
    pub fn new(host: Rc<dyn Host>) -> Self {
        let side = host.side();
        Self {
            inner: Rc::new(Inner {
                host,
                side,
                defs: RefCell::new(BTreeMap::new()),
                running: RefCell::new(Vec::new()),
                exports: RefCell::new(HashMap::new()),
                commands: RefCell::new(BTreeMap::new()),
                cancel: Cell::new(false),
                last_canceled: Cell::new(false),
                deferrals: RefCell::new(HashMap::new()),
                queued: RefCell::new(Vec::new()),
                changes: RefCell::new(Vec::new()),
                invoking: RefCell::new(Vec::new()),
                pages: RefCell::new(BTreeMap::new()),
                nui_inbox: RefCell::new(Vec::new()),
                entered: Cell::new(None),
                depth: Cell::new(0),
                watchdog: Cell::new(Duration::from_secs(if side == Side::Client { 3 } else { 10 })),
            }),
        }
    }

    /// How long one call into Lua may run before it is stopped with an error.
    pub fn set_watchdog(&self, d: Duration) {
        self.inner.watchdog.set(d);
    }

    pub fn host(&self) -> Rc<dyn Host> {
        self.inner.host.clone()
    }

    fn print(&self, text: &str) {
        self.inner.host.print("vimp", text);
    }

    // ------------------------------------------------------------------ resource set

    /// Adds (or replaces, if stopped) a resource definition. Err: a manifest that does not parse.
    pub fn add(&self, name: &str, files: Rc<dyn Files>) -> Result<(), String> {
        if !valid_name(name) {
            return Err(format!("bad resource name: {name}"));
        }
        let src = files
            .read("fxmanifest.lua")
            .map(|d| ("fxmanifest.lua", d))
            .or_else(|| files.read("__resource.lua").map(|d| ("__resource.lua", d)))
            .ok_or_else(|| format!("{name}: no fxmanifest.lua"))?;
        let manifest = Manifest::parse(&String::from_utf8_lossy(&src.1), &format!("{name}/{}", src.0)).map_err(|e| e.0)?;
        let mut defs = self.inner.defs.borrow_mut();
        if let Some(d) = defs.get(name)
            && d.state != ResState::Stopped
        {
            // Kept; the new files take effect on restart.
            return Ok(());
        }
        defs.insert(name.to_string(), Def { files, manifest, state: ResState::Stopped });
        Ok(())
    }

    pub fn remove_stopped(&self, keep: &dyn Fn(&str) -> bool) {
        self.inner.defs.borrow_mut().retain(|n, d| d.state != ResState::Stopped || keep(n));
    }

    pub fn names(&self) -> Vec<String> {
        self.inner.defs.borrow().keys().cloned().collect()
    }

    pub fn state(&self, name: &str) -> Option<ResState> {
        self.inner.defs.borrow().get(name).map(|d| d.state)
    }

    pub fn running(&self) -> Vec<String> {
        self.inner.running.borrow().iter().map(|r| r.name.clone()).collect()
    }

    pub fn manifest(&self, name: &str) -> Option<Manifest> {
        self.inner.defs.borrow().get(name).map(|d| d.manifest.clone())
    }

    pub fn read_file(&self, resource: &str, path: &str) -> Option<Vec<u8>> {
        let files = self.inner.defs.borrow().get(resource).map(|d| d.files.clone())?;
        files.read(path)
    }

    /// Starts a resource and (first) what it depends on.
    pub fn start(&self, name: &str) -> Result<(), String> {
        self.start_inner(name, &mut Vec::new())
    }

    fn start_inner(&self, name: &str, chain: &mut Vec<String>) -> Result<(), String> {
        let (state, manifest, files) = {
            let defs = self.inner.defs.borrow();
            let d = defs.get(name).ok_or_else(|| format!("no such resource: {name}"))?;
            (d.state, d.manifest.clone(), d.files.clone())
        };
        if state == ResState::Started || state == ResState::Starting {
            return Ok(());
        }
        if chain.iter().any(|c| c == name) {
            return Err(format!("dependency cycle: {} -> {name}", chain.join(" -> ")));
        }
        if !manifest.for_this_game() {
            return Err(format!("{name} is not for this game (game {:?}; vimp runs gta6/common)", manifest.values("game")));
        }
        if self.inner.side == Side::Server {
            chain.push(name.to_string());
            for dep in manifest.values("dependency") {
                // `/server:1234`-style requirements are FiveM's build checks: none here.
                if dep.starts_with('/') {
                    continue;
                }
                self.start_inner(&dep, chain).map_err(|e| format!("{name} needs {dep}: {e}"))?;
            }
            chain.pop();
        }
        // onResourceStarting can cancel.
        if self.dispatch_local("onResourceStarting", Value::Nil, &[Value::str(name)]) {
            return Err(format!("{name}: start cancelled by a script"));
        }
        self.set_state(name, ResState::Starting);
        let res = match self.create_state(name) {
            Ok(r) => r,
            Err(e) => {
                self.inner.running.borrow_mut().retain(|r| r.name != name);
                self.set_state(name, ResState::Stopped);
                return Err(format!("{name}: {e}"));
            }
        };
        let kind = if self.inner.side == Side::Server { "server_script" } else { "client_script" };
        let mut patterns = manifest.values("shared_script");
        patterns.extend(manifest.values(kind));
        let scripts = resolve(&patterns, &files.list());
        for s in scripts {
            let (code, chunk) = if let Some(rest) = s.strip_prefix('@') {
                let (other, path) = rest.split_once('/').unwrap_or((rest, ""));
                (self.read_file(other, path), format!("@{other}/{path}"))
            } else {
                (files.read(&s), format!("@{name}/{s}"))
            };
            let Some(code) = code else {
                self.print(&format!("{name}: could not load {s} (missing)"));
                continue;
            };
            let r = self.guard(|| res.lua.load(&code[..]).set_name(chunk.clone()).set_mode(mlua::ChunkMode::Text).exec());
            if let Err(e) = r {
                self.inner.host.print(name, &format!("^1SCRIPT ERROR in {chunk}: {e}^7"));
            }
        }
        self.set_state(name, ResState::Started);
        let has_client_files = !self.client_files(name).is_empty();
        if self.inner.side == Side::Server && has_client_files {
            self.inner.changes.borrow_mut().push((true, name.to_string()));
        }
        self.dispatch_local("onResourceStart", Value::Nil, &[Value::str(name)]);
        let side_event = if self.inner.side == Side::Server { "onServerResourceStart" } else { "onClientResourceStart" };
        self.dispatch_local(side_event, Value::Nil, &[Value::str(name)]);
        Ok(())
    }

    fn set_state(&self, name: &str, s: ResState) {
        if let Some(d) = self.inner.defs.borrow_mut().get_mut(name) {
            d.state = s;
        }
    }

    /// Stops a resource and (first) the started resources that depend on it.
    pub fn stop(&self, name: &str) -> Result<(), String> {
        let state = self.state(name).ok_or_else(|| format!("no such resource: {name}"))?;
        if state != ResState::Started {
            return Ok(());
        }
        let dependents: Vec<String> = {
            let defs = self.inner.defs.borrow();
            defs.iter()
                .filter(|(n, d)| d.state == ResState::Started && *n != name && d.manifest.values("dependency").iter().any(|x| x == name))
                .map(|(n, _)| n.clone())
                .collect()
        };
        for d in dependents {
            let _ = self.stop(&d);
        }
        self.set_state(name, ResState::Stopping);
        self.dispatch_local("onResourceStop", Value::Nil, &[Value::str(name)]);
        let side_event = if self.inner.side == Side::Server { "onServerResourceStop" } else { "onClientResourceStop" };
        self.dispatch_local(side_event, Value::Nil, &[Value::str(name)]);
        self.inner.exports.borrow_mut().retain(|(r, _), _| r != name);
        self.inner.commands.borrow_mut().retain(|_, c| c.resource != name);
        self.inner.pages.borrow_mut().remove(name);
        let gone = {
            let mut running = self.inner.running.borrow_mut();
            let i = running.iter().position(|r| r.name == name);
            i.map(|i| running.remove(i))
        };
        drop(gone);
        self.set_state(name, ResState::Stopped);
        if self.inner.side == Side::Server && !self.client_files(name).is_empty() {
            self.inner.changes.borrow_mut().push((false, name.to_string()));
        }
        Ok(())
    }

    pub fn restart(&self, name: &str) -> Result<(), String> {
        self.stop(name)?;
        self.start(name)
    }

    pub fn stop_all(&self) {
        let names: Vec<String> = self.running().into_iter().rev().collect();
        for n in names {
            let _ = self.stop(&n);
        }
    }

    /// Starts and stops scripts asked for (StartResource / StopResource).
    pub fn run_queued(&self) {
        let q = std::mem::take(&mut *self.inner.queued.borrow_mut());
        for (start, name) in q {
            let r = if start { self.start(&name) } else { self.stop(&name) };
            if let Err(e) = r {
                self.print(&e);
            }
        }
    }

    /// (started?, name) of resources whose client files appeared or went.
    pub fn take_changes(&self) -> Vec<(bool, String)> {
        std::mem::take(&mut *self.inner.changes.borrow_mut())
    }

    /// The files clients download for a resource: the manifest, shared and client scripts,
    /// `file`s and the NUI-lite page.
    pub fn client_files(&self, name: &str) -> Vec<String> {
        let defs = self.inner.defs.borrow();
        let Some(d) = defs.get(name) else { return Vec::new() };
        let m = &d.manifest;
        let mut pats = m.values("shared_script");
        pats.extend(m.values("client_script"));
        if pats.is_empty() && m.values("file").is_empty() && m.values("nui_page").is_empty() {
            return Vec::new();
        }
        pats.extend(m.values("file"));
        pats.extend(m.values("nui_page"));
        let all = d.files.list();
        let mut out = vec![if d.files.read("fxmanifest.lua").is_some() { "fxmanifest.lua".to_string() } else { "__resource.lua".to_string() }];
        for f in resolve(&pats, &all) {
            if !f.starts_with('@') && all.contains(&f) && !out.contains(&f) {
                out.push(f);
            }
        }
        out
    }

    /// The client resource list (started resources with client files), with hashes.
    pub fn client_resources(&self) -> Vec<vimp_proto::ResourceInfo> {
        self.running()
            .into_iter()
            .filter_map(|n| {
                let files = self.client_files(&n);
                if files.is_empty() {
                    return None;
                }
                let infos = files
                    .iter()
                    .filter_map(|p| {
                        let data = self.read_file(&n, p)?;
                        Some(vimp_proto::FileInfo { path: p.clone(), size: data.len() as u32, hash: file_hash(&data) })
                    })
                    .collect();
                Some(vimp_proto::ResourceInfo { name: n, files: infos })
            })
            .collect()
    }

    // ------------------------------------------------------------------ calls into Lua

    /// Runs `f` as a call into Lua, under the watchdog.
    fn guard<T>(&self, f: impl FnOnce() -> R<T>) -> R<T> {
        let d = self.inner.depth.get();
        if d == 0 {
            self.inner.entered.set(Some(Instant::now()));
        }
        self.inner.depth.set(d + 1);
        let r = f();
        self.inner.depth.set(d);
        if d == 0 {
            self.inner.entered.set(None);
        }
        r
    }

    fn each_res(&self) -> Vec<Rc<Res>> {
        self.inner.running.borrow().clone()
    }

    fn res(&self, name: &str) -> Option<Rc<Res>> {
        self.inner.running.borrow().iter().find(|r| r.name == name).cloned()
    }

    /// Calls a global function of a resource's prelude with converted arguments.
    fn call_global(&self, res: &Rc<Res>, func: &str, args: &[Value], lead: Vec<LuaValue>) {
        let r: R<()> = self.guard(|| {
            let f: Function = res.lua.globals().raw_get(func)?;
            let mut mv: Vec<LuaValue> = lead;
            for a in args {
                mv.push(self.to_lua(res, a)?);
            }
            f.call::<()>(MultiValue::from_vec(mv))
        });
        if let Err(e) = r {
            self.inner.host.print(&res.name, &format!("^1SCRIPT ERROR: {e}^7"));
        }
    }

    /// A local event to every started resource; true if a handler cancelled it.
    pub fn dispatch_local(&self, name: &str, source: Value, args: &[Value]) -> bool {
        self.dispatch(name, source, args, false)
    }

    fn dispatch(&self, name: &str, source: Value, args: &[Value], net: bool) -> bool {
        let prev = self.inner.cancel.replace(false);
        self.inner.last_canceled.set(false);
        for res in self.each_res() {
            let lead = (|| -> R<Vec<LuaValue>> { Ok(vec![res.lua.create_string(name)?.into_lua_value(), self.to_lua(&res, &source)?, LuaValue::Boolean(net)]) })();
            match lead {
                Ok(lead) => self.call_global(&res, "__vimp_dispatch", args, lead),
                Err(e) => self.print(&e.to_string()),
            }
        }
        self.run_queued();
        let cancelled = self.inner.cancel.replace(prev);
        self.inner.last_canceled.set(cancelled);
        cancelled
    }

    /// A network event (payload: a MessagePack array of arguments) from `source`.
    pub fn net_event(&self, name: &str, payload: &[u8], source: i64) {
        let args = match Value::from_msgpack(payload) {
            Ok(Value::Array(a)) => a,
            Ok(Value::Nil) => Vec::new(),
            Ok(v) => vec![v],
            Err(e) => {
                self.print(&format!("event {name}: bad payload from {source}: {e}"));
                return;
            }
        };
        self.dispatch(name, Value::Int(source), &args, true);
    }

    /// Runs Citizen threads that are due; returns how many threads remain.
    pub fn tick(&self) -> usize {
        let now = self.inner.host.now_ms() as i64;
        let mut total = 0;
        for res in self.each_res() {
            let r: R<i64> = self.guard(|| {
                let f: Function = res.lua.globals().raw_get("__vimp_tick")?;
                f.call::<i64>(now)
            });
            match r {
                Ok(n) => total += n as usize,
                Err(e) => self.inner.host.print(&res.name, &format!("^1SCRIPT ERROR: {e}^7")),
            }
        }
        self.run_queued();
        total
    }

    /// `playerConnecting` for a joining player: its handlers' verdict.
    pub fn player_connecting(&self, id: u16, name: &str) -> Deferral {
        self.inner.deferrals.borrow_mut().insert(id, Deferral::default());
        let prev = self.inner.cancel.replace(false);
        for res in self.each_res() {
            self.call_global(&res, "__vimp_connecting", &[Value::Int(i64::from(id)), Value::str(name)], Vec::new());
        }
        let cancelled = self.inner.cancel.replace(prev);
        let mut deferrals = self.inner.deferrals.borrow_mut();
        let d = deferrals.entry(id).or_default();
        if cancelled && d.kick.is_none() {
            d.kick = Some(if d.reason.is_empty() { "connection refused by a script".into() } else { d.reason.clone() });
        }
        d.clone()
    }

    /// The deferral state now (deferred players are polled).
    pub fn deferral(&self, id: u16) -> Option<Deferral> {
        self.inner.deferrals.borrow().get(&id).cloned()
    }

    pub fn forget_deferral(&self, id: u16) {
        self.inner.deferrals.borrow_mut().remove(&id);
    }

    /// State bag changes, to the change handlers.
    pub fn bag_changed(&self, bag: BagId, key: &str, value: &Value, replicated: bool) {
        for res in self.each_res() {
            let lead = (|| -> R<Vec<LuaValue>> { Ok(vec![res.lua.create_string(bag.name())?.into_lua_value(), res.lua.create_string(key)?.into_lua_value()]) })();
            if let Ok(lead) = lead {
                self.call_global(&res, "__vimp_bag_changed", &[value.clone(), Value::Bool(replicated)], lead);
            }
        }
    }

    /// A command line (from the console: source 0, or a player). True if a script command ran.
    pub fn command(&self, source: i64, line: &str) -> bool {
        let mut parts = line.split_whitespace();
        let Some(cmd) = parts.next() else { return false };
        let cmd_l = cmd.to_ascii_lowercase();
        let args: Vec<Value> = parts.map(Value::str).collect();
        let (resource, restricted) = {
            let cmds = self.inner.commands.borrow();
            match cmds.get(&cmd_l) {
                Some(c) => (c.resource.clone(), c.restricted),
                None => return false,
            }
        };
        if restricted && !self.inner.host.ace_allowed(source, &format!("command.{cmd_l}")) {
            self.inner.host.print("vimp", &format!("access denied for command {cmd_l} (source {source})"));
            return true;
        }
        let Some(res) = self.res(&resource) else { return false };
        let r: R<()> = self.guard(|| {
            let cmds = self.inner.commands.borrow();
            let Some(c) = cmds.get(&cmd_l) else { return Ok(()) };
            let f: Function = res.lua.registry_value(&c.key)?;
            drop(cmds);
            let run: Function = res.lua.globals().raw_get("__vimp_run")?;
            let argt = res.lua.create_table()?;
            for (i, a) in args.iter().enumerate() {
                argt.raw_set(i + 1, self.to_lua(&res, a)?)?;
            }
            run.call::<()>((f, source, source, argt, line))
        });
        if let Err(e) = r {
            self.inner.host.print(&resource, &format!("^1SCRIPT ERROR in command {cmd_l}: {e}^7"));
        }
        self.run_queued();
        true
    }

    pub fn has_command(&self, name: &str) -> bool {
        self.inner.commands.borrow().contains_key(&name.to_ascii_lowercase())
    }

    pub fn command_names(&self) -> Vec<String> {
        self.inner.commands.borrow().keys().cloned().collect()
    }

    /// Calls an export from Rust.
    pub fn call_export(&self, resource: &str, name: &str, args: &[Value]) -> Result<Vec<Value>, String> {
        self.export_call(resource, name, args, "vimp").map_err(|e| e.to_string())
    }

    // ------------------------------------------------------------------ NUI-lite

    /// The side panel a NUI-lite page shows (the focused page first, else the newest).
    pub fn page(&self) -> Option<String> {
        let pages = self.inner.pages.borrow();
        pages.values().find(|p| p.focus && p.text.is_some()).or_else(|| pages.values().find(|p| p.text.is_some())).and_then(|p| p.text.clone())
    }

    pub fn page_focus(&self) -> Option<String> {
        self.inner.pages.borrow().iter().find(|(_, p)| p.focus).map(|(n, _)| n.clone())
    }

    /// A key for the focused page: `OnKey(name)` in its page script.
    pub fn page_key(&self, key: &str) -> bool {
        let Some(name) = self.page_focus() else { return false };
        let Some(res) = self.res(&name) else { return false };
        let r: R<()> = self.guard(|| {
            let env: Option<Table> = res.lua.globals().raw_get("__vimp_page")?;
            let Some(env) = env else { return Ok(()) };
            let f: Option<Function> = env.get("OnKey")?;
            if let Some(f) = f {
                f.call::<()>(key)?;
            }
            Ok(())
        });
        if let Err(e) = r {
            self.inner.host.print(&name, &format!("^1NUI page error: {e}^7"));
        }
        self.run_queued();
        true
    }

    /// Delivers SendNUIMessage messages to their pages (`OnMessage(msg)`).
    pub fn pump_pages(&self) {
        let inbox = std::mem::take(&mut *self.inner.nui_inbox.borrow_mut());
        for (name, msg) in inbox {
            let Some(res) = self.res(&name) else { continue };
            let r: R<()> = self.guard(|| {
                let env: Option<Table> = res.lua.globals().raw_get("__vimp_page")?;
                let Some(env) = env else { return Ok(()) };
                let f: Option<Function> = env.get("OnMessage")?;
                if let Some(f) = f {
                    f.call::<()>(self.to_lua(&res, &msg)?)?;
                }
                Ok(())
            });
            if let Err(e) = r {
                self.inner.host.print(&name, &format!("^1NUI page error: {e}^7"));
            }
        }
    }

    // ------------------------------------------------------------------ value conversion

    fn to_lua(&self, res: &Rc<Res>, v: &Value) -> R<LuaValue> {
        let weak = Rc::downgrade(&self.inner);
        value_to_lua_with(
            &res.lua,
            v,
            &mut |lua: &Lua, r: &str| {
                let (owner, id) = r.rsplit_once(':').unwrap_or((r, "0"));
                let owner = owner.to_string();
                let id: u64 = id.parse().unwrap_or(0);
                let w = weak.clone();
                let me = res.name.clone();
                Ok(LuaValue::Function(lua.create_function(move |lua, args: MultiValue| {
                    let Some(inner) = w.upgrade() else { return Err(lua_err("runtime gone")) };
                    let rt = Runtime { inner };
                    let Some(caller) = rt.res(&me) else { return Err(lua_err("resource stopped")) };
                    let vals = rt.from_lua_multi(&caller, args)?;
                    let out = rt.call_ref(&owner, id, &vals)?;
                    let mut mv = Vec::new();
                    for o in &out {
                        mv.push(rt.to_lua(&caller, o)?);
                    }
                    let _ = lua;
                    Ok(MultiValue::from_vec(mv))
                })?))
            },
            0,
        )
    }

    fn from_lua(&self, res: &Rc<Res>, v: &LuaValue) -> R<Value> {
        lua_to_value_with(v, 0, &mut |f: &Function| {
            let id = res.next_ref.get() + 1;
            res.next_ref.set(id);
            let key = res.lua.create_registry_value(f.clone()).ok()?;
            let mut refs = res.refs.borrow_mut();
            // Bounded: the oldest references go first.
            if refs.len() >= 20_000
                && let Some(old) = refs.keys().min().copied()
            {
                refs.remove(&old);
            }
            refs.insert(id, key);
            Some(Value::Map(vec![(Value::str(FUNCREF), Value::str(format!("{}:{id}", res.name)))]))
        })
    }

    fn from_lua_multi(&self, res: &Rc<Res>, args: MultiValue) -> R<Vec<Value>> {
        args.iter().map(|a| self.from_lua(res, a)).collect()
    }

    fn call_ref(&self, owner: &str, id: u64, args: &[Value]) -> R<Vec<Value>> {
        let res = self.res(owner).ok_or_else(|| lua_err(format!("function reference into stopped resource {owner}")))?;
        let f: Function = {
            let refs = res.refs.borrow();
            let key = refs.get(&id).ok_or_else(|| lua_err("stale function reference"))?;
            res.lua.registry_value(key)?
        };
        let mut mv = Vec::new();
        for a in args {
            mv.push(self.to_lua(&res, a)?);
        }
        let out = self.guard(|| f.call::<MultiValue>(MultiValue::from_vec(mv)))?;
        self.from_lua_multi(&res, out)
    }

    fn export_call(&self, resource: &str, name: &str, args: &[Value], caller: &str) -> R<Vec<Value>> {
        let res = self.res(resource).ok_or_else(|| lua_err(format!("no such export {name} in resource {resource} (not started)")))?;
        let f: Function = {
            let ex = self.inner.exports.borrow();
            let key = ex.get(&(resource.to_string(), name.to_string())).ok_or_else(|| lua_err(format!("no such export {name} in resource {resource}")))?;
            res.lua.registry_value(key)?
        };
        let mut mv = Vec::new();
        for a in args {
            mv.push(self.to_lua(&res, a)?);
        }
        self.inner.invoking.borrow_mut().push(caller.to_string());
        let out = self.guard(|| f.call::<MultiValue>(MultiValue::from_vec(mv)));
        self.inner.invoking.borrow_mut().pop();
        self.from_lua_multi(&res, out?)
    }

    // ------------------------------------------------------------------ the Lua state

    /// Makes a resource's Lua state, adds it to the running list (the prelude's calls into the
    /// host look it up there) and runs the prelude.
    fn create_state(&self, name: &str) -> R<Rc<Res>> {
        let client = self.inner.side == Side::Client;
        let libs = if client {
            StdLib::COROUTINE | StdLib::TABLE | StdLib::STRING | StdLib::UTF8 | StdLib::MATH | StdLib::OS
        } else {
            StdLib::ALL_SAFE
        };
        let lua = Lua::new_with(libs, LuaOptions::default())?;
        let _ = lua.set_memory_limit(if client { 256 << 20 } else { 1 << 30 });
        let g = lua.globals();
        // Text chunks only: precompiled bytecode is a way out of the sandbox.
        g.raw_set("loadfile", LuaValue::Nil)?;
        g.raw_set("dofile", LuaValue::Nil)?;
        let load: Function = g.raw_get("load")?;
        g.raw_set(
            "load",
            lua.create_function(move |lua, args: MultiValue| {
                let mut a: Vec<LuaValue> = args.into_iter().collect();
                // load(chunk, name, mode, env): text only; env passed on only when given (an
                // explicit nil would make the chunk's _ENV nil).
                let given_env = a.len() >= 4;
                a.resize(4, LuaValue::Nil);
                a[2] = LuaValue::String(lua.create_string("t")?);
                if !given_env {
                    a.truncate(3);
                }
                load.call::<MultiValue>(MultiValue::from_vec(a))
            })?,
        )?;
        if client {
            // os: the clock and dates only.
            let os: Table = g.raw_get("os")?;
            for k in ["execute", "exit", "remove", "rename", "tmpname", "getenv", "setlocale"] {
                os.raw_set(k, LuaValue::Nil)?;
            }
        }
        // The watchdog: a call into Lua that runs too long is stopped with an error.
        let weak = Rc::downgrade(&self.inner);
        // A global hook: Lua's coroutines (every thread, handler and command runs in one) inherit
        // it from the thread that creates them.
        lua.set_global_hook(mlua::HookTriggers::new().every_nth_instruction(100_000), move |_, _| {
            if let Some(inner) = weak.upgrade()
                && let Some(t) = inner.entered.get()
                && t.elapsed() > inner.watchdog.get()
            {
                return Err(mlua::Error::runtime("script ran too long (watchdog): stopped"));
            }
            Ok(mlua::VmState::Continue)
        })?;
        let res = Rc::new(Res { name: name.to_string(), lua, refs: RefCell::new(HashMap::new()), next_ref: Cell::new(0) });
        self.inner.running.borrow_mut().push(res.clone());
        let rt_table = self.make_rt(&res)?;
        res.lua.globals().raw_set("__rt", rt_table)?;
        res.lua.load(PRELUDE).set_name("@vimp/prelude.lua").exec()?;
        // NUI-lite page script, in its own environment.
        if client
            && let Some(page) = self.manifest(name).and_then(|m| m.first("nui_page"))
        {
            let files = self.inner.defs.borrow().get(name).map(|d| d.files.clone());
            if let Some(code) = files.and_then(|f| f.read(&page)) {
                if page.ends_with(".html") || page.ends_with(".htm") {
                    self.inner.host.print(name, "NUI-lite pages are Lua (nui_page 'page.lua'); HTML needs a browser Larp does not have");
                } else {
                    self.load_page(&res, &code, &format!("@{name}/{page}"))?;
                }
            }
        }
        if client && let Some(ui) = self.manifest(name).and_then(|m| m.first("ui_page")) {
            self.inner.host.print(
                name,
                &format!("ui_page '{ui}': HTML NUI is not available on Larp (no browser in game); SendNUIMessage goes to a nui_page script if the resource has one"),
            );
        }
        Ok(res)
    }

    fn load_page(&self, res: &Res, code: &[u8], chunk: &str) -> R<()> {
        let lua = &res.lua;
        let env = lua.create_table()?;
        let g = lua.globals();
        for k in ["string", "table", "math", "utf8", "pairs", "ipairs", "type", "tostring", "tonumber", "select", "next", "print", "json", "pcall", "error", "unpack"] {
            env.raw_set(k, g.raw_get::<LuaValue>(k)?)?;
        }
        let weak = Rc::downgrade(&self.inner);
        let name = res.name.clone();
        // Render(rows): each row {text=, value=, tone=, selected=, rule=, head=, title=}.
        env.raw_set(
            "Render",
            lua.create_function(move |_, rows: Option<Table>| {
                let Some(inner) = weak.upgrade() else { return Ok(()) };
                let text = match rows {
                    None => None,
                    Some(rows) => Some(render_rows(&rows)?),
                };
                inner.pages.borrow_mut().entry(name.clone()).or_default().text = text.filter(|t| !t.is_empty());
                Ok(())
            })?,
        )?;
        let weak = Rc::downgrade(&self.inner);
        let name = res.name.clone();
        env.raw_set(
            "PostCallback",
            lua.create_function(move |lua, (cb, data): (String, LuaValue)| {
                let Some(inner) = weak.upgrade() else { return Ok(()) };
                let rt = Runtime { inner };
                let Some(res) = rt.res(&name) else { return Ok(()) };
                let f: Function = lua.globals().raw_get("__vimp_nui_callback")?;
                let _ = res;
                f.call::<()>((cb, data))
            })?,
        )?;
        let weak = Rc::downgrade(&self.inner);
        let name = res.name.clone();
        env.raw_set(
            "SetFocus",
            lua.create_function(move |_, on: bool| {
                if let Some(inner) = weak.upgrade() {
                    inner.pages.borrow_mut().entry(name.clone()).or_default().focus = on;
                }
                Ok(())
            })?,
        )?;
        lua.globals().raw_set("__vimp_page", env.clone())?;
        lua.load(code).set_name(chunk).set_mode(mlua::ChunkMode::Text).set_environment(env).exec()
    }

    fn make_rt(&self, res: &Res) -> R<Table> {
        let lua = &res.lua;
        let t = lua.create_table()?;
        let name = res.name.clone();
        t.raw_set("resource", name.as_str())?;
        t.raw_set("is_server", self.inner.side == Side::Server)?;
        let w = Rc::downgrade(&self.inner);

        // Helper: a function with the runtime and this resource.
        macro_rules! func {
            ($key:expr, |$rt:ident, $res:ident, $lua:ident, $args:ident| $body:block) => {{
                let w = w.clone();
                let rname = name.clone();
                t.raw_set(
                    $key,
                    lua.create_function(move |$lua, $args: MultiValue| {
                        let Some(inner) = w.upgrade() else { return Err(lua_err("runtime gone")) };
                        let $rt = Runtime { inner };
                        let Some($res) = $rt.res(&rname) else { return Err(lua_err("resource not running")) };
                        let _ = &$res;
                        $body
                    })?,
                )?;
            }};
        }

        func!("print", |rt, res, _lua, args| {
            let s = args.iter().map(|a| a.to_string().unwrap_or_default()).collect::<Vec<_>>().join(" ");
            rt.inner.host.print(&res.name, &s);
            Ok(MultiValue::new())
        });
        func!("now", |rt, _res, lua, _args| { Ok(MultiValue::from_vec(vec![LuaValue::Integer(rt.inner.host.now_ms() as i64)])).map(|m| { let _ = lua; m }) });
        func!("json_encode", |rt, res, lua, args| {
            let v = rt.from_lua(&res, args.iter().next().unwrap_or(&LuaValue::Nil))?;
            let s = serde_json::to_string(&to_json(&v)).map_err(lua_err)?;
            Ok(MultiValue::from_vec(vec![LuaValue::String(lua.create_string(s)?)]))
        });
        func!("json_decode", |rt, res, _lua, args| {
            let s = match args.iter().next() {
                Some(LuaValue::String(s)) => s.to_str()?.to_string(),
                _ => return Ok(MultiValue::from_vec(vec![LuaValue::Nil])),
            };
            match serde_json::from_str::<serde_json::Value>(&s) {
                Ok(j) => Ok(MultiValue::from_vec(vec![rt.to_lua(&res, &from_json(&j))?])),
                Err(_) => Ok(MultiValue::from_vec(vec![LuaValue::Nil])),
            }
        });
        func!("joaat", |_rt, _res, _lua, args| {
            let s = args.iter().next().and_then(|a| a.to_string().ok()).unwrap_or_default();
            Ok(MultiValue::from_vec(vec![LuaValue::Integer(i64::from(joaat(&s) as i32))]))
        });
        func!("model_key", |_rt, _res, _lua, args| {
            let k = match args.iter().next() {
                Some(LuaValue::Integer(i)) => *i,
                Some(v) => parse_model(&v.to_string().unwrap_or_default()) as i64,
                None => 0,
            };
            Ok(MultiValue::from_vec(vec![LuaValue::Integer(k)]))
        });
        func!("invoking", |rt, _res, lua, _args| {
            let i = rt.inner.invoking.borrow().last().cloned();
            Ok(MultiValue::from_vec(vec![match i {
                Some(s) => LuaValue::String(lua.create_string(s)?),
                None => LuaValue::Nil,
            }]))
        });
        func!("trigger", |rt, res, _lua, args| {
            let mut it = args.into_iter();
            let ev = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let vals: Vec<Value> = it.map(|a| rt.from_lua(&res, &a)).collect::<R<_>>()?;
            let src = res.lua.globals().raw_get::<LuaValue>("source").map(|s| lua_to_value(&s, 0).unwrap_or(Value::Nil)).unwrap_or(Value::Nil);
            rt.dispatch(&ev, src, &vals, false);
            Ok(MultiValue::new())
        });
        func!("cancel", |rt, _res, _lua, _args| {
            rt.inner.cancel.set(true);
            Ok(MultiValue::new())
        });
        func!("was_canceled", |rt, _res, _lua, _args| { Ok(MultiValue::from_vec(vec![LuaValue::Boolean(rt.inner.cancel.get() || rt.inner.last_canceled.get())])) });
        func!("net_event", |rt, res, _lua, args| {
            let mut it = args.into_iter();
            let target = match it.next() {
                Some(LuaValue::Integer(i)) => i,
                Some(LuaValue::Number(n)) => n as i64,
                _ => -1,
            };
            let ev = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let vals: Vec<Value> = it.map(|a| rt.from_lua(&res, &a)).collect::<R<_>>()?;
            rt.inner.host.net_event(target, &ev, Value::Array(vals).to_msgpack());
            Ok(MultiValue::new())
        });
        func!("defer", |rt, _res, _lua, args| {
            let mut it = args.into_iter();
            let id = it.next().and_then(|v| v.as_integer()).unwrap_or(0) as u16;
            let action = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let msg = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            if let Some(d) = rt.inner.deferrals.borrow_mut().get_mut(&id) {
                match action.as_str() {
                    "defer" => d.deferred = true,
                    "update" => d.message = msg,
                    "done" => d.done = Some(msg),
                    "reason" => d.reason = msg,
                    _ => {}
                }
            }
            Ok(MultiValue::new())
        });
        func!("export", |rt, res, _lua, args| {
            let mut it = args.into_iter();
            let ename = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let Some(LuaValue::Function(f)) = it.next() else { return Err(lua_err("exports(name, function)")) };
            let key = res.lua.create_registry_value(f)?;
            rt.inner.exports.borrow_mut().insert((res.name.clone(), ename), key);
            Ok(MultiValue::new())
        });
        func!("call_export", |rt, res, _lua, args| {
            let mut it = args.into_iter();
            let target = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let ename = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let vals: Vec<Value> = it.map(|a| rt.from_lua(&res, &a)).collect::<R<_>>()?;
            let out = rt.export_call(&target, &ename, &vals, &res.name)?;
            let mut mv = Vec::new();
            for o in &out {
                mv.push(rt.to_lua(&res, o)?);
            }
            Ok(MultiValue::from_vec(mv))
        });
        func!("command", |rt, res, _lua, args| {
            let mut it = args.into_iter();
            let cname = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default().to_ascii_lowercase();
            let Some(LuaValue::Function(f)) = it.next() else { return Err(lua_err("RegisterCommand(name, function, restricted)")) };
            let restricted = matches!(it.next(), Some(LuaValue::Boolean(true)));
            let key = res.lua.create_registry_value(f)?;
            rt.inner.commands.borrow_mut().insert(cname, Command { resource: res.name.clone(), key, restricted });
            Ok(MultiValue::new())
        });
        func!("execute", |rt, res, _lua, args| {
            let line = args.iter().next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            if let Err(e) = rt.inner.host.call("ExecuteCommand", vec![Value::str(line)], &res.name) {
                return Err(lua_err(e));
            }
            Ok(MultiValue::new())
        });
        func!("bag_get", |rt, res, _lua, args| {
            let mut it = args.into_iter();
            let bag = it.next().and_then(|v| v.to_string().ok()).and_then(|s| BagId::parse(&s));
            let key = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let v = bag.and_then(|b| rt.inner.host.bag_get(b, &key)).unwrap_or(Value::Nil);
            Ok(MultiValue::from_vec(vec![rt.to_lua(&res, &v)?]))
        });
        func!("bag_set", |rt, res, _lua, args| {
            let mut it = args.into_iter();
            let bagname = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let Some(bag) = BagId::parse(&bagname) else { return Err(lua_err(format!("no such state bag: {bagname}"))) };
            let key = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let val = rt.from_lua(&res, &it.next().unwrap_or(LuaValue::Nil))?;
            let replicated = matches!(it.next(), Some(LuaValue::Boolean(true)));
            rt.inner.host.bag_set(bag, &key, val, replicated).map_err(lua_err)?;
            Ok(MultiValue::new())
        });
        func!("me", |rt, _res, _lua, _args| { Ok(MultiValue::from_vec(vec![LuaValue::Integer(i64::from(rt.inner.host.local_player()))])) });
        func!("net_id", |rt, _res, _lua, args| {
            let h = args.iter().next().and_then(|v| v.as_integer()).unwrap_or(0);
            Ok(MultiValue::from_vec(vec![LuaValue::Integer(rt.inner.host.net_id_of(h))]))
        });
        func!("entity_of", |rt, _res, _lua, args| {
            let n = args.iter().next().and_then(|v| v.as_integer()).unwrap_or(0);
            Ok(MultiValue::from_vec(vec![LuaValue::Integer(rt.inner.host.entity_of_net(n))]))
        });
        // Resources.
        func!("res_state", |rt, _res, lua, args| {
            let n = args.iter().next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let s = rt.state(&n).map_or("missing", ResState::name);
            Ok(MultiValue::from_vec(vec![LuaValue::String(lua.create_string(s)?)]))
        });
        func!("res_start", |rt, _res, _lua, args| {
            let n = args.iter().next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let ok = rt.state(&n).is_some();
            if ok {
                rt.inner.queued.borrow_mut().push((true, n));
            }
            Ok(MultiValue::from_vec(vec![LuaValue::Boolean(ok)]))
        });
        func!("res_stop", |rt, _res, _lua, args| {
            let n = args.iter().next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let ok = rt.state(&n) == Some(ResState::Started);
            if ok {
                rt.inner.queued.borrow_mut().push((false, n));
            }
            Ok(MultiValue::from_vec(vec![LuaValue::Boolean(ok)]))
        });
        func!("res_count", |rt, _res, _lua, _args| { Ok(MultiValue::from_vec(vec![LuaValue::Integer(rt.names().len() as i64)])) });
        func!("res_by_index", |rt, _res, lua, args| {
            let i = args.iter().next().and_then(|v| v.as_integer()).unwrap_or(-1);
            let names = rt.names();
            Ok(MultiValue::from_vec(vec![match usize::try_from(i).ok().and_then(|i| names.get(i)) {
                Some(n) => LuaValue::String(lua.create_string(n)?),
                None => LuaValue::Nil,
            }]))
        });
        func!("res_meta", |rt, _res, lua, args| {
            let mut it = args.into_iter();
            let r = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let key = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let idx = it.next().and_then(|v| v.as_integer()).unwrap_or(0);
            let key = crate::manifest::normalise_key(&key);
            // `<directive>_extra`: the directive's extra table, as JSON (FiveM's way).
            let v = rt.manifest(&r).and_then(|m| match key.strip_suffix("_extra") {
                Some(base) if idx == 0 => m.extra(base).map(|x| serde_json::to_string(&to_json(x)).unwrap_or_default()),
                _ => m.values(&key).get(idx.max(0) as usize).cloned(),
            });
            Ok(MultiValue::from_vec(vec![match v {
                Some(s) => LuaValue::String(lua.create_string(s)?),
                None => LuaValue::Nil,
            }]))
        });
        func!("res_meta_count", |rt, _res, _lua, args| {
            let mut it = args.into_iter();
            let r = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let key = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let n = rt.manifest(&r).map_or(0, |m| m.values(&crate::manifest::normalise_key(&key)).len());
            Ok(MultiValue::from_vec(vec![LuaValue::Integer(n as i64)]))
        });
        func!("res_load", |rt, _res, lua, args| {
            let mut it = args.into_iter();
            let r = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let p = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            Ok(MultiValue::from_vec(vec![match rt.read_file(&r, &p) {
                Some(d) => LuaValue::String(lua.create_string(d)?),
                None => LuaValue::Nil,
            }]))
        });
        func!("res_save", |rt, _res, _lua, args| {
            let mut it = args.into_iter();
            let r = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let p = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let data = match it.next() {
                Some(LuaValue::String(s)) => s.as_bytes().to_vec(),
                _ => Vec::new(),
            };
            let files = rt.inner.defs.borrow().get(&r).map(|d| d.files.clone());
            let ok = files.is_some_and(|f| f.write(&p, &data));
            Ok(MultiValue::from_vec(vec![LuaValue::Boolean(ok)]))
        });
        func!("res_path", |rt, _res, lua, args| {
            let r = args.iter().next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let root = rt.inner.defs.borrow().get(&r).and_then(|d| d.files.root());
            Ok(MultiValue::from_vec(vec![match root {
                Some(p) => LuaValue::String(lua.create_string(p.to_string_lossy().as_bytes())?),
                None => LuaValue::Nil,
            }]))
        });
        // Host functions.
        func!("host_functions", |rt, _res, lua, _args| {
            let names = rt.inner.host.functions();
            let t = lua.create_table()?;
            for (i, n) in names.iter().enumerate() {
                t.raw_set(i + 1, *n)?;
            }
            Ok(MultiValue::from_vec(vec![LuaValue::Table(t)]))
        });
        func!("host_function", |rt, res, lua, args| {
            let fname = args.iter().next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let w = Rc::downgrade(&rt.inner);
            let rname = res.name.clone();
            let f = lua.create_function(move |_, args: MultiValue| {
                let Some(inner) = w.upgrade() else { return Err(lua_err("runtime gone")) };
                let rt = Runtime { inner };
                let Some(res) = rt.res(&rname) else { return Err(lua_err("resource not running")) };
                let vals: Vec<Value> = args.iter().map(|a| rt.from_lua(&res, a)).collect::<R<_>>()?;
                let out = rt.inner.host.call(&fname, vals, &rname).map_err(lua_err)?;
                let mut mv = Vec::new();
                for o in &out {
                    mv.push(rt.to_lua(&res, o)?);
                }
                rt.run_queued_later();
                Ok(MultiValue::from_vec(mv))
            })?;
            Ok(MultiValue::from_vec(vec![LuaValue::Function(f)]))
        });
        // Natives (client).
        func!("invoke", |rt, res, _lua, args| {
            let mut it = args.into_iter();
            let hash = match it.next() {
                Some(LuaValue::Integer(i)) => i as u64,
                Some(LuaValue::Number(n)) => n as u64,
                Some(LuaValue::String(s)) => {
                    let s = s.to_str()?.to_string();
                    let table = rt.inner.host.natives();
                    table.as_ref().and_then(|t| t.get(&s).or_else(|| t.by_upper(&s)).map(|n| n.hash)).unwrap_or_else(|| crate::natives::sdk_hash(&s))
                }
                _ => return Err(lua_err("Citizen.InvokeNative(hash, ...)")),
            };
            let sig = rt.inner.host.natives().and_then(|t| t.sig_of_hash(hash).cloned());
            let rest: Vec<LuaValue> = it.collect();
            rt.invoke_native(&res, hash, sig.as_ref(), rest)
        });
        func!("native", |rt, res, lua, args| {
            let k = args.iter().next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let Some(table) = rt.inner.host.natives() else { return Ok(MultiValue::from_vec(vec![LuaValue::Nil])) };
            let Some(n) = table.get(&k).cloned() else { return Ok(MultiValue::from_vec(vec![LuaValue::Nil])) };
            let w = Rc::downgrade(&rt.inner);
            let rname = res.name.clone();
            let f = lua.create_function(move |_, args: MultiValue| {
                let Some(inner) = w.upgrade() else { return Err(lua_err("runtime gone")) };
                let rt = Runtime { inner };
                let Some(res) = rt.res(&rname) else { return Err(lua_err("resource not running")) };
                rt.invoke_native(&res, n.hash, n.sig.as_ref(), args.into_iter().collect())
            })?;
            Ok(MultiValue::from_vec(vec![LuaValue::Function(f)]))
        });
        // NUI-lite.
        func!("nui_send", |rt, res, _lua, args| {
            let v = rt.from_lua(&res, args.iter().next().unwrap_or(&LuaValue::Nil))?;
            rt.inner.nui_inbox.borrow_mut().push((res.name.clone(), v));
            Ok(MultiValue::new())
        });
        func!("nui_focus", |rt, res, _lua, args| {
            let on = matches!(args.iter().next(), Some(LuaValue::Boolean(true)));
            rt.inner.pages.borrow_mut().entry(res.name.clone()).or_default().focus = on;
            Ok(MultiValue::new())
        });
        func!("nui_focused", |rt, res, _lua, _args| {
            let on = rt.inner.pages.borrow().get(&res.name).is_some_and(|p| p.focus);
            Ok(MultiValue::from_vec(vec![LuaValue::Boolean(on)]))
        });
        func!("nui_reply", |rt, res, lua, args| {
            let mut it = args.into_iter();
            let cb = it.next().and_then(|v| v.to_string().ok()).unwrap_or_default();
            let result = rt.from_lua(&res, &it.next().unwrap_or(LuaValue::Nil))?;
            let msg = Value::Map(vec![(Value::str("callback"), Value::str(cb)), (Value::str("result"), result)]);
            rt.inner.nui_inbox.borrow_mut().push((res.name.clone(), msg));
            let _ = lua;
            Ok(MultiValue::new())
        });
        Ok(t)
    }

    /// Starts/stops asked for inside a host function run after the outermost call.
    fn run_queued_later(&self) {}

    // ------------------------------------------------------------------ natives

    fn invoke_native(&self, res: &Rc<Res>, hash: u64, sig: Option<&Sig>, args: Vec<LuaValue>) -> R<MultiValue> {
        let host = self.inner.host.clone();
        let m = marshal(&res.lua, sig, &args, &|h| host.entity_ref(h))?;
        let ret = host.invoke(hash, &m.cells);
        // Pointer results come back after the return value (FiveM's order).
        let mut out = Vec::new();
        let kind = m.result.or_else(|| sig.map(|s| s.ret)).unwrap_or(Ret::Int);
        match kind {
            Ret::Void => {}
            Ret::Int => out.push(LuaValue::Integer(i64::from(ret[0] as u32 as i32))),
            Ret::Hash64 => out.push(LuaValue::Integer(ret[0] as i64)),
            Ret::Float => out.push(LuaValue::Number(f64::from(c2f(ret[0])))),
            Ret::Bool => out.push(LuaValue::Boolean(ret[0] & 0xFF != 0)),
            Ret::Str => {
                let p = ret[0] as *const std::ffi::c_char;
                out.push(if p.is_null() || !self.inner.host.natives().is_some() {
                    LuaValue::Nil
                } else {
                    // SAFETY: a native that returns a string returns a NUL-terminated one it owns.
                    let s = unsafe { std::ffi::CStr::from_ptr(p) };
                    LuaValue::String(res.lua.create_string(s.to_bytes())?)
                });
            }
            Ret::Entity => out.push(LuaValue::Integer(host.entity_handle([ret[0], ret[1]]))),
            Ret::Vec3 => {
                let v = vec_of(&ret);
                out.push(make_vec(&res.lua, v)?);
            }
        }
        for (kind, cell) in m.outs.iter() {
            out.push(match kind {
                PtrKind::Int => LuaValue::Integer(i64::from(cell[0] as u32 as i32)),
                PtrKind::Float => LuaValue::Number(f64::from(c2f(cell[0]))),
                PtrKind::Vector => make_vec(&res.lua, vec_of(&cell[..]))?,
            });
        }
        drop(m);
        Ok(MultiValue::from_vec(out))
    }
}

fn make_vec(lua: &Lua, v: [f32; 3]) -> R<LuaValue> {
    let f: Function = lua.globals().raw_get("vector3")?;
    f.call::<LuaValue>((f64::from(v[0]), f64::from(v[1]), f64::from(v[2])))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PtrKind {
    Int,
    Float,
    Vector,
}

/// A native call's cells, ready to go, with the memory its pointers point at.
pub struct Marshalled {
    pub cells: Vec<u64>,
    pub result: Option<Ret>,
    /// Pointer outputs: boxed so their addresses stay put.
    pub outs: Vec<(PtrKind, Box<[u64; 4]>)>,
    pub strings: Vec<std::ffi::CString>,
    pub refs: Vec<Box<[u64; 2]>>,
}

fn marker_of(v: &LuaValue) -> Option<String> {
    let LuaValue::Table(t) = v else { return None };
    let mt = t.metatable()?;
    mt.raw_get::<Option<String>>("__vimp_marker").ok().flatten()
}

fn vec3_of(t: &Table) -> Option<[f32; 3]> {
    let mt = t.metatable()?;
    let _n: i64 = mt.raw_get("__vimp_vector").ok()?;
    let g = |k: &str| t.raw_get::<f64>(k).unwrap_or(0.0) as f32;
    Some([g("x"), g("y"), g("z")])
}

/// Lua arguments -> native cells. With a signature, each argument takes its type's cells;
/// without, cells follow the Lua types (integer, float bits, bool, string pointer, vector3 as
/// two cells, `Citizen.Entity(h)` as two cells). Markers ask for result types and pointers.
pub fn marshal(lua: &Lua, sig: Option<&Sig>, args: &[LuaValue], entity: &dyn Fn(i64) -> Option<[u64; 2]>) -> R<Marshalled> {
    let _ = lua;
    let mut m = Marshalled { cells: Vec::new(), result: None, outs: Vec::new(), strings: Vec::new(), refs: Vec::new() };
    let mut real: Vec<&LuaValue> = Vec::new();
    for a in args {
        match marker_of(a).as_deref() {
            Some("int") => m.result = Some(Ret::Int),
            Some("long") => m.result = Some(Ret::Hash64),
            Some("float") => m.result = Some(Ret::Float),
            Some("string") => m.result = Some(Ret::Str),
            Some("vector") => m.result = Some(Ret::Vec3),
            Some("entity") => m.result = Some(Ret::Entity),
            _ => real.push(a),
        }
    }
    let int_of = |v: &LuaValue| -> u64 {
        match v {
            LuaValue::Integer(i) => *i as u64,
            LuaValue::Number(n) => *n as i64 as u64,
            LuaValue::Boolean(b) => u64::from(*b),
            _ => 0,
        }
    };
    let float_of = |v: &LuaValue| -> f32 {
        match v {
            LuaValue::Integer(i) => *i as f32,
            LuaValue::Number(n) => *n as f32,
            _ => 0.0,
        }
    };
    let ent = |v: &LuaValue, m: &mut Marshalled| -> [u64; 2] {
        let h = match v {
            LuaValue::Integer(i) => *i,
            LuaValue::Number(n) => *n as i64,
            LuaValue::Table(t) => t.raw_get::<i64>("h").unwrap_or(0),
            _ => 0,
        };
        let _ = m;
        entity(h).unwrap_or([0, 0])
    };
    for (i, a) in real.iter().enumerate() {
        let want = sig.and_then(|s| s.args.get(i)).copied();
        let marker = marker_of(a);
        match (want, a) {
            (_, v) if matches!(marker.as_deref(), Some("pint" | "pfloat" | "pvector")) => {
                let kind = match marker.as_deref() {
                    Some("pint") => PtrKind::Int,
                    Some("pfloat") => PtrKind::Float,
                    _ => PtrKind::Vector,
                };
                let mut cell = Box::new([0u64; 4]);
                if let LuaValue::Table(t) = v
                    && let Ok(init) = t.raw_get::<LuaValue>("v")
                {
                    cell[0] = if kind == PtrKind::Float { f2c(float_of(&init)) } else { int_of(&init) };
                }
                m.cells.push(cell.as_ptr() as u64);
                m.outs.push((kind, cell));
            }
            (_, v) if marker.as_deref() == Some("entityarg") => {
                let r = ent(v, &mut m);
                m.cells.extend_from_slice(&r);
            }
            (Some(Arg::Entity), v) => {
                let r = ent(v, &mut m);
                m.cells.extend_from_slice(&r);
            }
            (Some(Arg::EntityPtr), v) => {
                let r = Box::new(ent(v, &mut m));
                m.cells.push(r.as_ptr() as u64);
                m.refs.push(r);
            }
            (Some(Arg::Vec3), LuaValue::Table(t)) | (None, LuaValue::Table(t)) if vec3_of(t).is_some() => {
                let v = vec3_of(t).unwrap_or_default();
                m.cells.push(pack_xy(v[0], v[1]));
                m.cells.push(f2c(v[2]));
            }
            (Some(Arg::Vec3), _) => {
                m.cells.push(0);
                m.cells.push(0);
            }
            (Some(Arg::Float), v) => m.cells.push(f2c(float_of(v))),
            (Some(Arg::Bool), v) => m.cells.push(u64::from(match v {
                LuaValue::Boolean(b) => *b,
                LuaValue::Nil => false,
                LuaValue::Integer(i) => *i != 0,
                _ => true,
            })),
            (_, LuaValue::String(s)) => {
                let c = std::ffi::CString::new(s.as_bytes().to_vec()).unwrap_or_default();
                m.cells.push(c.as_ptr() as u64);
                m.strings.push(c);
            }
            (None, LuaValue::Number(n)) => m.cells.push(f2c(*n as f32)),
            (_, v) => m.cells.push(int_of(v)),
        }
    }
    Ok(m)
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// NUI-lite rows -> overlay panel text.
fn render_rows(rows: &Table) -> R<String> {
    let mut out = Vec::new();
    for row in rows.clone().sequence_values::<Table>() {
        let row = row?;
        let get = |k: &str| row.raw_get::<Option<String>>(k).ok().flatten();
        let flag = |k: &str| row.raw_get::<Option<bool>>(k).ok().flatten().unwrap_or(false);
        let clean = |s: String| s.chars().map(|c| if c.is_control() || c == '\x1e' || c == '\x1f' { ' ' } else { c }).collect::<String>();
        if flag("rule") {
            out.push("R".to_string());
            continue;
        }
        let band = if flag("head") {
            'H'
        } else if flag("title") {
            'T'
        } else if flag("selected") {
            'S'
        } else {
            'P'
        };
        let tone = get("tone").unwrap_or_else(|| if band == 'H' { "h".into() } else { "t".into() });
        let mut line = format!("{band}\x1f1\x1e{tone}\x1e{}", clean(get("text").unwrap_or_default()));
        if let Some(v) = get("value") {
            let col = row.raw_get::<Option<i64>>("col").ok().flatten().unwrap_or(24).clamp(2, 150);
            line.push_str(&format!("\x1f{col}\x1ev\x1e{}", clean(v)));
        }
        out.push(line);
        if out.len() >= 40 {
            break;
        }
    }
    Ok(out.join("\n"))
}

pub fn to_json(v: &Value) -> serde_json::Value {
    use serde_json::Value as J;
    match v {
        Value::Nil => J::Null,
        Value::Bool(b) => J::Bool(*b),
        Value::Int(i) => J::from(*i),
        Value::Float(f) => serde_json::Number::from_f64(*f).map(J::Number).unwrap_or(J::Null),
        Value::Str(s) => J::String(s.clone()),
        Value::Bin(b) => J::String(String::from_utf8_lossy(b).into_owned()),
        Value::Array(a) => J::Array(a.iter().map(to_json).collect()),
        Value::Map(m) => {
            if m.is_empty() {
                return J::Array(Vec::new());
            }
            J::Object(
                m.iter()
                    .map(|(k, x)| {
                        let key = match k {
                            Value::Str(s) => s.clone(),
                            Value::Int(i) => i.to_string(),
                            other => format!("{other:?}"),
                        };
                        (key, to_json(x))
                    })
                    .collect(),
            )
        }
    }
}

pub fn from_json(j: &serde_json::Value) -> Value {
    use serde_json::Value as J;
    match j {
        J::Null => Value::Nil,
        J::Bool(b) => Value::Bool(*b),
        J::Number(n) => n.as_i64().map(Value::Int).unwrap_or_else(|| Value::Float(n.as_f64().unwrap_or(0.0))),
        J::String(s) => Value::Str(s.clone()),
        J::Array(a) => Value::Array(a.iter().map(from_json).collect()),
        J::Object(o) => Value::Map(o.iter().map(|(k, v)| (Value::Str(k.clone()), from_json(v))).collect()),
    }
}

trait IntoLuaValue {
    fn into_lua_value(self) -> LuaValue;
}
impl IntoLuaValue for mlua::String {
    fn into_lua_value(self) -> LuaValue {
        LuaValue::String(self)
    }
}

#[allow(dead_code)]
fn _variadic_used(_: Variadic<LuaValue>) {}
