-- races (vimp), shared settings.
--
-- How the AI races (docs/race-research.md): the game's own race scripts drive each racer to the next point with
-- TASK_VEHICLE_DRIVE_TO_DESTINATION, queue the one after with _TASK_VEHICLE_ADD_NEXT_DESTINATION, and set ability,
-- racing modifier and aggressiveness to 1.0 with SET_VEHICLE_IS_RACING on the car. No native builds a route from
-- points, so a racer is given the next checkpoint each time it reaches one.

RaceConfig = {
  -- A checkpoint counts within this many metres (the game's own arrival checks use 4-10 m; cars are fast).
  radius = 14.0,
  -- Most AI racers in one race, and the default when a race is started without a number.
  maxAi = 7,
  defaultAi = 3,
  maxLaps = 20,
  -- Seconds of countdown after everyone is on the grid.
  countdown = 5,
  -- After the first finisher, the others have this long (s) before the race ends.
  finishGrace = 60,
  -- AI cars (VI model names; VI Menu's Sports / Super lists) and drivers (generic people).
  aiCars = { 'banshee', 'carbonizzare', 'comet7', 'coquette', 'growler', 'sultan', 'schafter3', 'neon', 'tempesta', 'italirsx', 'zorrusso', 'furia' },
  aiDrivers = { 'cmp_abcc_m_00', 'ie_allam_m_00', 'ie_armcr_m_00', 'ie_armcr_m_01', 'ie_atmfn_m_00', 'fro_barbw_m_00' },
  -- The car you get when a race starts and you are on foot.
  playerCar = 'sultan',
  -- AI driving, as the race scripts set it the game's scripts: top speed (m/s), driving style,
  -- the extra int, stop range and straight-line distance. Skill scales the racing modifier and the top speed.
  ai = { speed = 70.0, style = 0x104216, mode = 4, stopRange = 10.0, straight = 10.0 },
  skills = { easy = 0.6, normal = 0.85, hard = 1.0 },
  -- Grid: rows behind the start, two columns.
  gridRowGap = 8.0,
  gridColGap = 4.5,
}

-- Progress score: higher is further on. lap starts at 1; cp is the index of the next checkpoint (1-based).
function RaceScore(lap, cp, ncp)
  return (lap - 1) * ncp + (cp - 1)
end

-- Checkpoints of a lap race repeat; a point-to-point race (laps == 1) ends at the last one.
function RaceTotal(ncp, laps)
  return ncp * laps
end

-- The grid slot i (1-based) behind a start {x, y, z, h}: two columns, rows going back.
function RaceGridSlot(start, i)
  local row = math.floor((i - 1) / 2)
  local col = ((i - 1) % 2 == 0) and -1.0 or 1.0
  local r = math.rad(start.h + 0.0)
  -- The game's heading 0 faces +y; forward = (-sin h, cos h), right = (cos h, sin h).
  local fx, fy = -math.sin(r), math.cos(r)
  local rx, ry = math.cos(r), math.sin(r)
  local back = row * RaceConfig.gridRowGap + 2.0
  local side = col * RaceConfig.gridColGap * 0.5
  return { x = start.x - fx * back + rx * side, y = start.y - fy * back + ry * side, z = start.z + 0.5, h = start.h }
end

function RaceFormatTime(ms)
  if not ms or ms < 0 then return '--:--.-' end
  local s = ms / 1000.0
  return ('%02d:%04.1f'):format(math.floor(s / 60), s % 60)
end
