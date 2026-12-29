-- Hostile: checks that executor functions behave as without a logger: newcclosure wrapping,
-- hookfunction + restore, clonefunction identity, and whether request was already hooked.
local function p(k, v) print("PROBE|" .. k .. "=" .. tostring(v)) end
local probe = function(x) return x * 2 end
local wrapped = newcclosure(probe)
p("wrapped.c", iscclosure(wrapped))
p("wrapped.result", wrapped(21))
p("wrapped.info", table.concat({tostring(debug.info(wrapped, "s")), tostring(debug.info(wrapped, "n"))}, ","))
local clone = clonefunction(request)
p("clone.eq", clone == request)
p("clone.c", iscclosure(clone))
local calls = 0
local old = hookfunction(print, function(...) calls += 1; return nil end)
print("swallowed")
hookfunction(print, old)
p("hooked_print_calls", calls)
p("request.is_hooked", isfunctionhooked and isfunctionhooked(request))
p("rawequal_request_http_request", rawequal(request, http_request))
local mt = getrawmetatable(game)
local before = mt.__namecall
local h
h = hookmetamethod(game, "__namecall", function(...) return h(...) end)
p("namecall.changed", mt.__namecall ~= before)
p("FindFirstChild_works", game:FindFirstChild("Workspace") ~= nil)
