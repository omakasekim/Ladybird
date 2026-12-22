-- recipes.theme-schedule: a day theme and a night theme by the clock.
--
--   require("recipes.theme-schedule").setup { day = "Ladybird Day", night = "Ladybird Night",
--                                             day_start = 7, night_start = 19 }
--
-- Hours may be fractional (7.5 = 07:30). The theme is chosen when init.lua loads, and a timer
-- reloads the config at the next switch, so the change happens on time without polling.
-- Call setup before any `ladybird.set { theme = ... }` you want to win over it.
local lb = ladybird

local TS = {}

local function minutes(h)
  return math.floor(h * 60 + 0.5)
end

--- Pick the theme for clock `t` (an os.date("*t") table). Returns theme, seconds to the switch.
function TS.pick(t, o)
  local now = t.hour * 60 + t.min
  local ds, ns = minutes(o.day_start), minutes(o.night_start)
  local is_day
  if ds <= ns then
    is_day = now >= ds and now < ns
  else
    is_day = now >= ds or now < ns
  end
  local next_at = is_day and ns or ds
  local delta = (next_at - now) % (24 * 60)
  if delta == 0 then delta = 24 * 60 end
  local secs = delta * 60 - (t.sec or 0)
  return is_day and o.day or o.night, math.max(secs, 60)
end

function TS.setup(o)
  o = o or {}
  local cfg = {
    day = o.day or "Ladybird Day",
    night = o.night or "Ladybird Night",
    day_start = o.day_start or 7,
    night_start = o.night_start or 19,
  }
  local clock = o.clock or function() return os.date("*t") end
  local theme, secs = TS.pick(clock(), cfg)
  -- Following the system appearance would fight the schedule.
  lb.set { theme = theme, follow_system_appearance = false }
  TS.timer = lb.after(secs, function() lb.reload() end)
  TS.theme, TS.next_in = theme, secs
  return TS
end

return TS
