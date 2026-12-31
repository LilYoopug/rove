-- envmore (31 Dec, E2 #20): runs of a one-line function that called different things are told apart.
local j = 0
local p2 = setmetatable({}, {__call = function(_, x) j += 1; if j % 2 == 0 then print("EM_01 even", x) else print("EM_02 odd", x) end end})
p2("a"); p2("b"); p2("c")
print("EM_03 done")
