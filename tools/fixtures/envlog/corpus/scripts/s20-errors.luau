-- Surface (errors): caught errors of every kind, a failing task, then an uncaught error.
print(pcall(error, "plain"))
print(pcall(error, {code = 1}))
print(pcall(function() local x = nil; return x.y end))
print(xpcall(function() error("in xpcall") end, function(m) return "handled: " .. tostring(m) end))
print(pcall(game.GetService, game, "NotAService"))
task.spawn(function() error("error in spawned thread") end)
task.wait(0.1)
error("uncaught at the end")
