//! Lua resource tests: the FiveM API surface on a test host (no network, no game).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use vimp_proto::{BagId, Value};
use vimp_script::natives::{NativeTable, c2f, f2c, pack_xy, sdk_hash};
use vimp_script::{Host, MemFiles, ResState, Runtime, Side};

#[derive(Default)]
struct TestHost {
    client: bool,
    now: Cell<u64>,
    log: RefCell<Vec<String>>,
    sent: RefCell<Vec<(i64, String, Vec<Value>)>>,
    bags: RefCell<HashMap<(BagId, String), Value>>,
    invoked: RefCell<Vec<(u64, Vec<u64>)>>,
    ret: Cell<[u64; 4]>,
    natives: Option<Rc<NativeTable>>,
    commands: RefCell<Vec<String>>,
}

impl Host for TestHost {
    fn side(&self) -> Side {
        if self.client { Side::Client } else { Side::Server }
    }
    fn now_ms(&self) -> u64 {
        self.now.get()
    }
    fn print(&self, resource: &str, text: &str) {
        self.log.borrow_mut().push(format!("[{resource}] {text}"));
    }
    fn net_event(&self, target: i64, name: &str, payload: Vec<u8>) {
        let Ok(Value::Array(a)) = Value::from_msgpack(&payload) else { panic!("payload is not an array") };
        self.sent.borrow_mut().push((target, name.to_string(), a));
    }
    fn bag_get(&self, bag: BagId, key: &str) -> Option<Value> {
        self.bags.borrow().get(&(bag, key.to_string())).cloned()
    }
    fn bag_set(&self, bag: BagId, key: &str, value: Value, _replicated: bool) -> Result<(), String> {
        if self.client && bag == BagId::Global {
            return Err("clients may not set the global bag".into());
        }
        self.bags.borrow_mut().insert((bag, key.to_string()), value);
        Ok(())
    }
    fn functions(&self) -> Vec<&'static str> {
        vec!["Echo", "ExecuteCommand", "GetPlayerName"]
    }
    fn call(&self, name: &str, args: Vec<Value>, _resource: &str) -> Result<Vec<Value>, String> {
        match name {
            "Echo" => Ok(args),
            "ExecuteCommand" => {
                self.commands.borrow_mut().push(args.first().and_then(|a| a.as_str()).unwrap_or("").to_string());
                Ok(vec![])
            }
            "GetPlayerName" => Ok(vec![Value::str(format!("p{}", args.first().and_then(Value::as_i64).unwrap_or(0)))]),
            _ => Err(format!("no {name}")),
        }
    }
    fn local_player(&self) -> u16 {
        7
    }
    fn ace_allowed(&self, source: i64, object: &str) -> bool {
        source == 0 || (source == 1 && object == "command.secret")
    }
    fn natives(&self) -> Option<Rc<NativeTable>> {
        self.natives.clone()
    }
    fn invoke(&self, hash: u64, cells: &[u64]) -> [u64; 4] {
        self.invoked.borrow_mut().push((hash, cells.to_vec()));
        self.ret.get()
    }
    fn entity_ref(&self, handle: i64) -> Option<[u64; 2]> {
        (handle > 0).then_some([handle as u64 * 0x100, 0xAB])
    }
    fn entity_handle(&self, r: [u64; 2]) -> i64 {
        (r[0] / 0x100) as i64
    }
}

fn rig(client: bool) -> (Rc<TestHost>, Runtime) {
    let mut h = TestHost { client, ..Default::default() };
    if client {
        let mut t = NativeTable::default();
        t.add_names("1 0x100 GET_ENTITY_COORDS high\n2 0x200 SET_ENTITY_COORDS_NO_OFFSET high\n3 0x300 GET_PLAYER_NAME high\n4 0x400 SOME_UNTYPED_NATIVE low\n");
        t.add_builtin();
        h.natives = Some(Rc::new(t));
    }
    let h = Rc::new(h);
    let rt = Runtime::new(h.clone());
    (h, rt)
}

fn add(rt: &Runtime, name: &str, manifest: &str, files: &[(&str, &str)]) {
    let mut all: Vec<(&str, &str)> = vec![("fxmanifest.lua", manifest)];
    all.extend_from_slice(files);
    rt.add(name, Rc::new(MemFiles::with(&all))).unwrap();
}

fn logged(h: &TestHost, needle: &str) -> bool {
    h.log.borrow().iter().any(|l| l.contains(needle))
}

fn tick_to(h: &TestHost, rt: &Runtime, ms: u64) {
    while h.now.get() < ms {
        h.now.set(h.now.get() + 10);
        rt.tick();
    }
}

#[test]
fn events_threads_and_timeouts() {
    let (h, rt) = rig(false);
    add(&rt, "a", "server_script 's.lua'", &[(
        "s.lua",
        r#"
        AddEventHandler('greet', function(who, n) print('hello ' .. who .. ' ' .. n .. ' from ' .. tostring(source)) end)
        local h2 = AddEventHandler('greet', function() print('second handler') end)
        RemoveEventHandler(h2)
        CreateThread(function()
          print('thread start')
          Wait(100)
          print('thread after wait at ' .. GetGameTimer())
        end)
        SetTimeout(250, function() print('timeout fired') end)
        AddEventHandler('stopme', function() CancelEvent() end)
        "#,
    )]);
    add(&rt, "b", "server_script 's.lua'", &[("s.lua", "TriggerEvent('greet', 'world', 42) TriggerEvent('stopme') print('cancelled=' .. tostring(WasEventCanceled()))")]);
    rt.start("a").unwrap();
    rt.start("b").unwrap();
    assert!(logged(&h, "[a] hello world 42"), "{:?}", h.log.borrow());
    assert!(logged(&h, "[b] cancelled=true"), "{:?}", h.log.borrow());
    assert!(!logged(&h, "second handler"));
    // WasEventCanceled after TriggerEvent returns refers to that event.
    rt.tick();
    assert!(logged(&h, "thread start"));
    tick_to(&h, &rt, 120);
    assert!(logged(&h, "thread after wait at 100"), "{:?}", h.log.borrow());
    assert!(!logged(&h, "timeout fired"));
    tick_to(&h, &rt, 300);
    assert!(logged(&h, "timeout fired"));
    assert!(rt.dispatch_local("stopme", Value::Nil, &[]), "a handler cancelled it");
    assert!(!rt.dispatch_local("greet", Value::Nil, &[Value::str("x"), Value::Int(1)]));
}

#[test]
fn net_events_need_registering_and_carry_source() {
    let (h, rt) = rig(false);
    add(&rt, "r", "server_script 's.lua'", &[(
        "s.lua",
        r#"
        RegisterNetEvent('ok:event', function(a, b) print(('net %s %s from %d'):format(a, b.k, source)) TriggerClientEvent('reply', source, a, { 1, 2, 3 }) end)
        AddEventHandler('local:only', function() print('should not run from the net') end)
        "#,
    )]);
    rt.start("r").unwrap();
    let payload = Value::Array(vec![Value::str("x"), Value::Map(vec![(Value::str("k"), Value::str("v"))])]).to_msgpack();
    rt.net_event("ok:event", &payload, 3);
    rt.net_event("local:only", &Value::Array(vec![]).to_msgpack(), 3);
    assert!(logged(&h, "net x v from 3"), "{:?}", h.log.borrow());
    assert!(!logged(&h, "should not run"));
    assert!(logged(&h, "not registered with RegisterNetEvent"));
    let sent = h.sent.borrow();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, 3);
    assert_eq!(sent[0].1, "reply");
    assert_eq!(sent[0].2, vec![Value::str("x"), Value::Array(vec![Value::Int(1), Value::Int(2), Value::Int(3)])]);
    // Garbage payloads are refused, not crashed on.
    rt.net_event("ok:event", &[0xC1, 0xFF], 3);
}

#[test]
fn exports_function_references_and_invoking() {
    let (h, rt) = rig(false);
    add(&rt, "lib", "server_script 's.lua'", &[(
        "s.lua",
        r#"
        exports('add', function(a, b) return a + b, 'sum' end)
        exports('call', function(cb) return cb(20) + 1 end)
        exports('who', function() return GetInvokingResource() end)
        "#,
    )]);
    add(&rt, "user", "server_script 's.lua'\ndependency 'lib'", &[(
        "s.lua",
        r#"
        local s, w = exports.lib:add(2, 3)
        print('add', s, w)
        print('call', exports.lib:call(function(x) return x * 2 end))
        print('who', exports['lib']:who())
        print('missing', pcall(function() return exports.lib:nope() end))
        "#,
    )]);
    rt.start("user").unwrap();
    assert_eq!(rt.state("lib"), Some(ResState::Started), "dependency started first");
    assert!(logged(&h, "add 5 sum"), "{:?}", h.log.borrow());
    assert!(logged(&h, "call 41"));
    assert!(logged(&h, "who user"));
    assert!(logged(&h, "missing false"));
    assert_eq!(rt.call_export("lib", "add", &[Value::Int(1), Value::Int(1)]).unwrap()[0], Value::Int(2));
    // Stopping lib stops user (it depends on lib); exports go with it.
    rt.stop("lib").unwrap();
    assert_eq!(rt.state("user"), Some(ResState::Stopped));
    assert!(rt.call_export("lib", "add", &[]).is_err());
}

#[test]
fn commands_restricted_and_execute() {
    let (h, rt) = rig(false);
    add(&rt, "c", "server_script 's.lua'", &[(
        "s.lua",
        r#"
        RegisterCommand('hello', function(src, args, raw) print(('hello from %d: %s | %s'):format(src, table.concat(args, ','), raw)) end, false)
        RegisterCommand('secret', function(src) print('secret ran for ' .. src) end, true)
        RegisterCommand('admin', function(src) print('admin ran for ' .. src) end, true)
        RegisterCommand('run', function() ExecuteCommand('hello again') end, false)
        "#,
    )]);
    rt.start("c").unwrap();
    assert!(rt.command(2, "hello a b"));
    assert!(logged(&h, "hello from 2: a,b | hello a b"));
    assert!(rt.command(1, "secret"));
    assert!(logged(&h, "secret ran for 1"));
    assert!(rt.command(2, "admin"));
    assert!(!logged(&h, "admin ran for 2"), "restricted");
    assert!(rt.command(0, "ADMIN"), "console may, names are case-insensitive");
    assert!(logged(&h, "admin ran for 0"));
    assert!(!rt.command(0, "nothing"));
    assert!(rt.command(0, "run"));
    assert_eq!(*h.commands.borrow(), ["hello again"]);
    rt.stop("c").unwrap();
    assert!(!rt.has_command("hello"), "commands go with their resource");
}

#[test]
fn state_bags_and_change_handlers() {
    let (h, rt) = rig(true);
    add(&rt, "b", "client_script 'c.lua'", &[(
        "c.lua",
        r#"
        LocalPlayer.state:set('job', 'taxi', true)
        print('job', LocalPlayer.state.job, Player(7).state.job, Player(-1).state.job)
        print('global set', pcall(function() GlobalState.x = 1 end))
        AddStateBagChangeHandler('weather', 'global', function(bag, key, value, _, rep) print('changed', bag, key, value, rep) end)
        AddStateBagChangeHandler('', '', function(bag, key) print('any', bag, key) end)
        "#,
    )]);
    rt.start("b").unwrap();
    assert!(logged(&h, "job taxi taxi taxi"), "{:?}", h.log.borrow());
    assert!(logged(&h, "global set false"));
    rt.bag_changed(BagId::Global, "weather", &Value::str("rain"), true);
    rt.tick();
    assert!(logged(&h, "changed global weather rain true"));
    assert!(logged(&h, "any global weather"));
    rt.bag_changed(BagId::Player(3), "hp", &Value::Int(5), true);
    assert!(logged(&h, "any player:3 hp"));
    assert_eq!(h.bags.borrow().get(&(BagId::Player(7), "job".into())), Some(&Value::str("taxi")));
}

#[test]
fn connecting_deferrals() {
    let (h, rt) = rig(false);
    add(&rt, "gate", "server_script 's.lua'", &[(
        "s.lua",
        r#"
        AddEventHandler('playerConnecting', function(name, setKickReason, deferrals)
          local src = source
          if name == 'banned' then
            setKickReason('you are banned')
            CancelEvent()
            return
          end
          if name == 'slow' then
            deferrals.defer()
            Wait(0)
            deferrals.update('checking...')
            Wait(100)
            deferrals.done()
          end
          if name == 'refused' then
            deferrals.defer()
            Wait(50)
            deferrals.done('not today')
          end
          if name == 'noted' then setKickReason('only noted') end
          print('connecting ' .. name .. ' as ' .. src)
        end)
        "#,
    )]);
    rt.start("gate").unwrap();
    let d = rt.player_connecting(1, "banned");
    assert_eq!(d.kick.as_deref(), Some("you are banned"));
    let d = rt.player_connecting(2, "fine");
    assert!(d.kick.is_none() && !d.deferred && d.done.is_none());
    assert!(logged(&h, "connecting fine as 2"));
    let d = rt.player_connecting(5, "noted");
    assert!(d.kick.is_none(), "setKickReason alone does not refuse");
    let d = rt.player_connecting(3, "slow");
    assert!(d.deferred && d.done.is_none());
    tick_to(&h, &rt, 50);
    assert_eq!(rt.deferral(3).unwrap().message, "checking...");
    tick_to(&h, &rt, 200);
    assert_eq!(rt.deferral(3).unwrap().done.as_deref(), Some(""));
    rt.player_connecting(4, "refused");
    tick_to(&h, &rt, 300);
    assert_eq!(rt.deferral(4).unwrap().done.as_deref(), Some("not today"));
}

#[test]
fn lifecycle_dependencies_and_errors() {
    let (h, rt) = rig(false);
    add(&rt, "x", "server_script 's.lua'\ndependency 'y'", &[("s.lua", "AddEventHandler('onResourceStop', function(r) print('stop seen ' .. r) end)")]);
    add(&rt, "y", "server_script 's.lua'\ndependency 'x'", &[("s.lua", "")]);
    assert!(rt.start("x").unwrap_err().contains("cycle"));
    add(&rt, "five", "game 'gta5'\nserver_script 's.lua'", &[("s.lua", "")]);
    assert!(rt.start("five").unwrap_err().contains("not for this game"));
    add(&rt, "bad", "server_script 's.lua'", &[("s.lua", "this is not lua")]);
    rt.start("bad").unwrap();
    assert!(logged(&h, "SCRIPT ERROR"), "a broken script is reported, the resource still starts");
    add(&rt, "err", "server_script 's.lua'", &[("s.lua", "CreateThread(function() error('boom') end)")]);
    rt.start("err").unwrap();
    rt.tick();
    assert!(logged(&h, "boom"));
    add(&rt, "watch", "server_script 's.lua'", &[("s.lua", "AddEventHandler('onResourceStart', function(r) print('started ' .. r) end) AddEventHandler('onResourceStop', function(r) print('stopped ' .. r) end)")]);
    rt.start("watch").unwrap();
    add(&rt, "toggled", "server_script 's.lua'", &[("s.lua", "print('toggled runs')")]);
    rt.restart("toggled").unwrap_or(());
    rt.start("toggled").unwrap();
    rt.restart("toggled").unwrap();
    assert!(logged(&h, "started toggled"));
    assert!(logged(&h, "stopped toggled"));
    assert_eq!(h.log.borrow().iter().filter(|l| l.contains("toggled runs")).count(), 2);
    // StartResource/StopResource from a script run after the current call.
    add(&rt, "ctl", "server_script 's.lua'", &[("s.lua", "print('state', GetResourceState('toggled'), GetResourceState('nope')) StopResource('toggled')")]);
    rt.start("ctl").unwrap();
    assert!(logged(&h, "state started missing"));
    assert_eq!(rt.state("toggled"), Some(ResState::Stopped));
    assert!(rt.add("bad name!", Rc::new(MemFiles::with(&[("fxmanifest.lua", "")]))).is_err());
}

#[test]
fn metadata_json_and_files() {
    let (h, rt) = rig(false);
    add(
        &rt,
        "meta",
        "server_script 's.lua'\nauthor 'me'\nresource_type 'map' { gameTypes = { freeroam = true } }\nfiles { 'data/*.json' }",
        &[
            ("s.lua", r#"
              print('author', GetResourceMetadata('meta', 'author', 0), GetNumResourceMetadata('meta', 'file'))
              local extra = json.decode(GetResourceMetadata('meta', 'resource_type_extra', 0))
              print('extra', extra.gameTypes.freeroam)
              local d = json.decode(LoadResourceFile('meta', 'data/a.json'))
              print('json', d.n, d.list[2], json.encode({ a = 1 }), json.encode({}))
              print('vec', json.encode(vector3(1, 2, 3)) ~= nil, vector3(1, 2, 3) + vector3(1, 1, 1), #vector3(3, 4, 0))
              print('hash', GetHashKey('adder'))
            "#),
            ("data/a.json", r#"{"n": 5, "list": [1, 2]}"#),
        ],
    );
    rt.start("meta").unwrap();
    assert!(logged(&h, "author me 1"), "{:?}", h.log.borrow());
    assert!(logged(&h, "extra true"));
    assert!(logged(&h, r#"json 5 2 {"a":1} []"#));
    assert!(logged(&h, "vec true vector3(2.000, 3.000, 4.000) 5.0"));
    // joaat('adder') = 0xB779A091, as a signed 32-bit int (FiveM's GetHashKey).
    assert!(logged(&h, &format!("hash {}", 0xB779_A091u32 as i32)));
}

#[test]
fn client_sandbox_and_watchdog() {
    let (h, rt) = rig(true);
    rt.set_watchdog(Duration::from_millis(200));
    add(&rt, "box", "client_script 'c.lua'", &[(
        "c.lua",
        r#"
        print('io', io == nil, 'execute', os.execute == nil, 'clock', type(os.clock))
        print('bytecode', load(string.dump(function() end)) == nil)
        print('text', load('return 1 + 1')(), load('return type(string)')(), load('return x', 'c', 't', { x = 5 })())
        RegisterCommand('spin', function() while true do end end, false)
        RegisterCommand('eat', function() local t = {} for i = 1, 1e9 do t[i] = string.rep('x', 1024) .. i end end, false)
        "#,
    )]);
    rt.start("box").unwrap();
    assert!(logged(&h, "io true execute true clock function"), "{:?}", h.log.borrow());
    assert!(logged(&h, "bytecode true"));
    assert!(logged(&h, "text 2 table 5"), "{:?}", h.log.borrow());
    assert!(rt.command(0, "spin"));
    assert!(logged(&h, "watchdog"), "{:?}", h.log.borrow());
    assert!(rt.command(0, "eat"));
    assert!(logged(&h, "memory") || logged(&h, "watchdog"), "{:?}", h.log.borrow());
    // The resource keeps working after both.
    assert!(rt.command(0, "spin") && rt.state("box") == Some(ResState::Started));
}

#[test]
fn natives_by_name_and_marshalling() {
    let (h, rt) = rig(true);
    // GET_ENTITY_COORDS returns a Vector3 in two cells.
    h.ret.set([pack_xy(1.5, -2.0), f2c(30.25), 0, 0]);
    add(&rt, "n", "client_script 'c.lua'", &[(
        "c.lua",
        r#"
        local c = GetEntityCoords(5, false)
        print('coords', c.x, c.y, c.z)
        SetEntityCoordsNoOffset(5, vector3(10.0, 20.0, 30.0), false, false, false)
        print('missing', DefinitelyNotANative == nil)
        Citizen.InvokeNative(0x400, 1, 2.5, true, 'text')
        Citizen.InvokeNative('SOME_UNTYPED_NATIVE', Citizen.Entity(9), Citizen.ResultAsFloat())
        local ok = pcall(function() return SomeUntypedNative(Citizen.PointerValueInt()) end)
        print('ptr', ok)
        "#,
    )]);
    rt.start("n").unwrap();
    assert!(logged(&h, "coords 1.5 -2.0 30.25"), "{:?}", h.log.borrow());
    assert!(logged(&h, "missing true"));
    let inv = h.invoked.borrow();
    let gec = sdk_hash("GET_ENTITY_COORDS");
    let (hash, cells) = &inv[0];
    // GET_ENTITY_COORDS has a built-in signature: an entity (two cells) and a bool.
    assert_eq!(*hash, gec);
    assert_eq!(cells, &vec![0x500, 0xAB, 0]);
    let (_, cells) = &inv[1];
    assert_eq!(cells[0..2], [0x500, 0xAB]);
    assert_eq!(cells[2], pack_xy(10.0, 20.0));
    assert_eq!(c2f(cells[3]), 30.0);
    let (hash, cells) = &inv[2];
    assert_eq!(*hash, 0x400, "an integer hash is used as given");
    assert_eq!(cells[0], 1);
    assert_eq!(c2f(cells[1]), 2.5);
    assert_eq!(cells[2], 1);
    assert_ne!(cells[3], 0, "a string is passed as a pointer");
    let (hash, cells) = &inv[3];
    assert_eq!(*hash, sdk_hash("SOME_UNTYPED_NATIVE"));
    assert_eq!(cells, &vec![0x900, 0xAB], "Citizen.Entity: two cells; the result marker is not an argument");
    assert!(logged(&h, "ptr true"));
}

#[test]
fn nui_lite_page() {
    let (h, rt) = rig(true);
    add(&rt, "ui", "client_script 'c.lua'\nnui_page 'page.lua'", &[
        (
            "c.lua",
            r#"
            RegisterCommand('open', function() SetNuiFocus(true, true) SendNUIMessage({ action = 'open', n = 3 }) end, false)
            RegisterNUICallback('pick', function(data, cb) print('picked ' .. data.item) cb({ ok = true }) end)
            "#,
        ),
        (
            "page.lua",
            r#"
            local n = 0
            function OnMessage(m)
              if m.action == 'open' then n = m.n end
              if m.callback == 'pick' then n = -1 end
              Render({ { text = 'title', head = true }, { text = 'count', value = tostring(n) } })
            end
            function OnKey(k) if k == 'enter' then PostCallback('pick', { item = 'first' }) end end
            "#,
        ),
    ]);
    rt.start("ui").unwrap();
    assert!(rt.page().is_none());
    rt.command(0, "open");
    rt.pump_pages();
    let page = rt.page().unwrap();
    assert!(page.starts_with("H\x1f1\x1eh\x1etitle"), "{page:?}");
    assert!(page.contains("count\x1f24\x1ev\x1e3"));
    assert_eq!(rt.page_focus().as_deref(), Some("ui"));
    assert!(rt.page_key("enter"));
    rt.tick();
    assert!(logged(&h, "picked first"), "{:?}", h.log.borrow());
    rt.pump_pages();
    assert!(rt.page().unwrap().contains("\x1e-1"));
}

#[test]
fn host_functions_are_globals() {
    let (h, rt) = rig(false);
    add(&rt, "f", "server_script 's.lua'", &[("s.lua", "local a, b, c = Echo(1, 'two', { 3 }) print('echo', a, b, c[1], select('#', Echo(1, 2)), GetPlayerName(4))")]);
    rt.start("f").unwrap();
    assert!(logged(&h, "echo 1 two 3 2 p4"), "{:?}", h.log.borrow());
}
