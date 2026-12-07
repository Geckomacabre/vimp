-- vimp prelude: runs first in every resource's Lua state and builds FiveM's scripting API
-- on top of the host table `__rt` (Rust). Original code; the API shape follows FiveM's.

local rt = __rt
__rt = nil
local RESOURCE = rt.resource
local IS_SERVER = rt.is_server
local co_create, co_resume, co_status, co_running, co_yield = coroutine.create, coroutine.resume, coroutine.status, coroutine.running, coroutine.yield
local unpack, pack = table.unpack, table.pack

-- ---------------------------------------------------------------- output
function print(...)
  local n = select('#', ...)
  local t = {}
  for i = 1, n do t[i] = tostring((select(i, ...))) end
  rt.print(table.concat(t, ' '))
end

local function report(err)
  rt.print('^1SCRIPT ERROR: ' .. tostring(err) .. '^7')
end

-- ---------------------------------------------------------------- vectors
local function vec_type(n)
  local names = { 'x', 'y', 'z', 'w' }
  local mt = { __vimp_vector = n }
  local ctor
  local function comps(v)
    if type(v) == 'number' then
      local t = {}
      for i = 1, n do t[i] = v end
      return t
    end
    local t = {}
    for i = 1, n do t[i] = rawget(v, names[i]) or 0.0 end
    return t
  end
  local function op(f)
    return function(a, b)
      local x, y = comps(a), comps(b)
      local r = {}
      for i = 1, n do r[i] = f(x[i], y[i]) end
      return ctor(unpack(r, 1, n))
    end
  end
  mt.__add = op(function(a, b) return a + b end)
  mt.__sub = op(function(a, b) return a - b end)
  mt.__mul = op(function(a, b) return a * b end)
  mt.__div = op(function(a, b) return a / b end)
  mt.__unm = function(a) local x = comps(a) local r = {} for i = 1, n do r[i] = -x[i] end return ctor(unpack(r, 1, n)) end
  mt.__eq = function(a, b) local x, y = comps(a), comps(b) for i = 1, n do if x[i] ~= y[i] then return false end end return true end
  mt.__len = function(a) local x = comps(a) local s = 0 for i = 1, n do s = s + x[i] * x[i] end return math.sqrt(s) end
  mt.__tostring = function(a) local x = comps(a) local s = {} for i = 1, n do s[i] = string.format('%.3f', x[i]) end return 'vector' .. n .. '(' .. table.concat(s, ', ') .. ')' end
  mt.__index = function(v, k)
    if type(k) == 'string' and #k > 1 and #k <= 4 then
      -- swizzles: v.xy, v.xyz
      local r = {}
      for i = 1, #k do
        local c = rawget(v, k:sub(i, i))
        if c == nil then return nil end
        r[i] = c
      end
      if #k == 2 then return vector2(unpack(r)) elseif #k == 3 then return vector3(unpack(r)) else return vector4(unpack(r)) end
    end
    return nil
  end
  ctor = function(...)
    local a = pack(...)
    local v = {}
    for i = 1, n do v[names[i]] = tonumber(a[i]) or 0.0 end
    return setmetatable(v, mt)
  end
  return ctor
end
vector2 = vec_type(2)
vector3 = vec_type(3)
vector4 = vec_type(4)
vec = function(...) local n = select('#', ...) if n == 2 then return vector2(...) elseif n == 4 then return vector4(...) end return vector3(...) end

-- ---------------------------------------------------------------- json, misc
json = { encode = rt.json_encode, decode = rt.json_decode }
function GetCurrentResourceName() return RESOURCE end
function GetGameTimer() return rt.now() end
function GetGameName() return IS_SERVER and 'gta6' or 'gta6' end
function IsDuplicityVersion() return IS_SERVER end
function GetHashKey(s) return rt.joaat(tostring(s)) end
function GetModelKey(s) return rt.model_key(s) end
function GetInvokingResource() return rt.invoking() end

-- ---------------------------------------------------------------- threads
Citizen = Citizen or {}
local threads = {}

local function step(th, now)
  local prev = source
  source = th.source
  local ok, w
  if th.args then
    local a = th.args
    th.args = nil
    ok, w = co_resume(th.co, unpack(a, 1, a.n))
  else
    ok, w = co_resume(th.co)
  end
  source = prev
  if not ok then
    report(w)
    return false
  end
  if co_status(th.co) == 'dead' then return false end
  th.wake = now + (tonumber(w) or 0)
  return true
end

local function run_now(fn, src, ...)
  local th = { co = co_create(fn), wake = 0, source = src, args = pack(...) }
  if step(th, rt.now()) then threads[#threads + 1] = th end
end
__vimp_run = run_now

function Citizen.CreateThread(fn)
  threads[#threads + 1] = { co = co_create(fn), wake = 0, source = source }
end
function Citizen.CreateThreadNow(fn, ...)
  run_now(fn, source, ...)
end
function Citizen.Wait(ms)
  local _, main = co_running()
  if main then error('Wait() is only allowed inside a thread (Citizen.CreateThread)', 2) end
  co_yield(ms or 0)
end
function Citizen.SetTimeout(ms, fn)
  threads[#threads + 1] = { co = co_create(fn), wake = rt.now() + (ms or 0), source = source }
end
function Citizen.Trace(s) rt.print(tostring(s)) end
CreateThread = Citizen.CreateThread
Wait = Citizen.Wait
SetTimeout = Citizen.SetTimeout

function __vimp_tick(now)
  local list = threads
  local n = #list
  local keep = {}
  for i = 1, n do
    local th = list[i]
    if th.wake <= now then
      if step(th, now) then keep[#keep + 1] = th end
    else
      keep[#keep + 1] = th
    end
  end
  -- Threads made during this tick start next tick.
  for i = n + 1, #list do keep[#keep + 1] = list[i] end
  threads = keep
  return #threads
end

-- promises
promise = {}
promise.__index = promise
function promise.new() return setmetatable({ state = 0 }, promise) end
function promise:resolve(v) if self.state == 0 then self.state = 1 self.value = v end end
function promise:reject(e) if self.state == 0 then self.state = 2 self.value = e end end
function Citizen.Await(p)
  while p.state == 0 do Citizen.Wait(0) end
  if p.state == 2 then error(p.value, 2) end
  return p.value
end

-- ---------------------------------------------------------------- events
local handlers, netsafe, next_handler = {}, {}, 0

function AddEventHandler(name, fn)
  next_handler = next_handler + 1
  local l = handlers[name]
  if not l then l = {} handlers[name] = l end
  l[#l + 1] = { id = next_handler, fn = fn }
  return { key = name, id = next_handler }
end
function RemoveEventHandler(h)
  if type(h) ~= 'table' then return end
  local l = handlers[h.key]
  if not l then return end
  for i = #l, 1, -1 do if l[i].id == h.id then table.remove(l, i) end end
end
function RegisterNetEvent(name, fn)
  netsafe[name] = true
  if fn then return AddEventHandler(name, fn) end
end
RegisterServerEvent = RegisterNetEvent

function __vimp_dispatch(name, src, isnet, ...)
  local l = handlers[name]
  if not l then return end
  if isnet and not netsafe[name] then
    rt.print(('event %s from the network was not registered with RegisterNetEvent: ignored'):format(name))
    return
  end
  local copy = { unpack(l) }
  for i = 1, #copy do run_now(copy[i].fn, src, ...) end
end

function TriggerEvent(name, ...) rt.trigger(name, ...) end
CancelEvent = rt.cancel
WasEventCanceled = rt.was_canceled

if IS_SERVER then
  function TriggerClientEvent(name, target, ...) rt.net_event(tonumber(target) or -1, name, ...) end
  function TriggerLatentClientEvent(name, target, _bps, ...) rt.net_event(tonumber(target) or -1, name, ...) end
else
  function TriggerServerEvent(name, ...) rt.net_event(-1, name, ...) end
  function TriggerLatentServerEvent(name, _bps, ...) rt.net_event(-1, name, ...) end
end

-- playerConnecting: setKickReason and deferrals are made here, per resource.
function __vimp_connecting(id, name)
  local l = handlers['playerConnecting']
  if not l then return end
  local function setKickReason(r) rt.defer(id, 'reason', tostring(r)) end
  local deferrals = {
    defer = function() rt.defer(id, 'defer', '') end,
    update = function(m) rt.defer(id, 'update', tostring(m)) end,
    presentCard = function() end,
    handover = function() end,
    done = function(r) rt.defer(id, 'done', r and tostring(r) or '') end,
  }
  local copy = { unpack(l) }
  for i = 1, #copy do run_now(copy[i].fn, id, name, setKickReason, deferrals) end
end

-- ---------------------------------------------------------------- exports
exports = setmetatable({}, {
  __call = function(_, name, fn) rt.export(name, fn) end,
  __index = function(_, res)
    local proxy = {}
    setmetatable(proxy, {
      __index = function(_, fname)
        return function(...)
          local a = pack(...)
          local first = 1
          if a.n > 0 and a[1] == proxy then first = 2 end
          return rt.call_export(res, fname, unpack(a, first, a.n))
        end
      end,
    })
    return proxy
  end,
})

-- ---------------------------------------------------------------- commands
function RegisterCommand(name, fn, restricted) rt.command(tostring(name), fn, restricted and true or false) end
function ExecuteCommand(line) rt.execute(tostring(line)) end

-- ---------------------------------------------------------------- state bags
local function bag(name)
  return setmetatable({}, {
    __index = function(_, k)
      if k == 'set' then
        return function(_, key, value, replicated) rt.bag_set(name, key, value, replicated and true or false) end
      end
      if k == 'bagName' then return name end
      return rt.bag_get(name, k)
    end,
    __newindex = function(_, k, v) rt.bag_set(name, k, v, true) end,
  })
end
GlobalState = bag('global')
function Player(id)
  if id == -1 and not IS_SERVER then id = rt.me() end
  return { state = bag('player:' .. tostring(id)) }
end
function Entity(h) return { state = bag('entity:' .. tostring(rt.net_id(h))) } end
if not IS_SERVER then
  LocalPlayer = setmetatable({}, { __index = function(_, k) if k == 'state' then return bag('player:' .. tostring(rt.me())) end end })
end
function GetPlayerFromStateBagName(n) return tonumber(n:match('^player:(%d+)$')) or 0 end
function GetEntityFromStateBagName(n) local id = tonumber(n:match('^entity:(%d+)$')) return id and rt.entity_of(id) or 0 end

local bag_handlers, next_bag = {}, 0
function AddStateBagChangeHandler(key, bagName, fn)
  next_bag = next_bag + 1
  bag_handlers[next_bag] = { key = key, bag = bagName, fn = fn }
  return next_bag
end
function RemoveStateBagChangeHandler(id) bag_handlers[id] = nil end
function __vimp_bag_changed(bagName, key, value, replicated)
  for _, h in pairs(bag_handlers) do
    if (h.key == nil or h.key == '' or h.key == key) and (h.bag == nil or h.bag == '' or h.bag == bagName) then
      run_now(h.fn, nil, bagName, key, value, 0, replicated)
    end
  end
end

-- ---------------------------------------------------------------- resources
GetResourceState = rt.res_state
StartResource = rt.res_start
StopResource = rt.res_stop
GetNumResources = rt.res_count
GetResourceByFindIndex = rt.res_by_index
GetResourceMetadata = rt.res_meta
GetNumResourceMetadata = rt.res_meta_count
LoadResourceFile = rt.res_load
if IS_SERVER then
  SaveResourceFile = rt.res_save
  GetResourcePath = rt.res_path
end

-- ---------------------------------------------------------------- natives (client)
if not IS_SERVER then
  Citizen.InvokeNative = rt.invoke
  local function marker(kind) return setmetatable({}, { __vimp_marker = kind }) end
  local R = {
    int = marker('int'), float = marker('float'), string = marker('string'), vector = marker('vector'),
    long = marker('long'), entity = marker('entity'),
    pint = marker('pint'), pfloat = marker('pfloat'), pvector = marker('pvector'),
  }
  function Citizen.ResultAsInteger() return R.int end
  function Citizen.ResultAsFloat() return R.float end
  function Citizen.ResultAsString() return R.string end
  function Citizen.ResultAsVector() return R.vector end
  function Citizen.ResultAsLong() return R.long end
  function Citizen.ResultAsEntity() return R.entity end
  function Citizen.PointerValueInt() return R.pint end
  function Citizen.PointerValueFloat() return R.pfloat end
  function Citizen.PointerValueVector() return R.pvector end
  function Citizen.PointerValueIntInitialized(v) return setmetatable({ v = v }, { __vimp_marker = 'pint' }) end
  function Citizen.PointerValueFloatInitialized(v) return setmetatable({ v = v }, { __vimp_marker = 'pfloat' }) end
  -- An integer handle passed as a two-cell entity argument to a native vimp has no signature for.
  function Citizen.Entity(h) return setmetatable({ h = h }, { __vimp_marker = 'entityarg' }) end

  -- NUI-lite (see README): messages go to the resource's `nui_page` script, not a browser.
  local nui_callbacks = {}
  function SendNUIMessage(msg) rt.nui_send(msg) end
  function SendNuiMessage(s) rt.nui_send(json.decode(s)) end
  function RegisterNUICallback(name, fn) nui_callbacks[name] = fn end
  RegisterNuiCallbackType = function() end
  function SetNuiFocus(focus, _cursor) rt.nui_focus(focus and true or false) end
  function IsNuiFocused() return rt.nui_focused() end
  function __vimp_nui_callback(name, data)
    local fn = nui_callbacks[name]
    if not fn then return end
    run_now(fn, nil, data, function(result) rt.nui_reply(name, result) end)
  end

  -- Chat and HUD text.
  function AddTextEntry() end
end

-- ---------------------------------------------------------------- host functions and native globals
for _, name in ipairs(rt.host_functions()) do
  local f = rt.host_function(name)
  _G[name] = f
end

setmetatable(_G, {
  __index = function(_, k)
    if type(k) ~= 'string' then return nil end
    local f = rt.native(k)
    if f then rawset(_G, k, f) end
    return f
  end,
})
