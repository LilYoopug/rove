-- envmore (31 Dec, E2 #11): loadstring sources written with escapes are strings in the script (shown),
-- and code built at run time replays as a function that does nothing, never a nil call.
local f = loadstring("print(\'EM_01 escaped\')")
f()
local g = loadstring("print(\"EM_02 dq\")")
g()
local h = loadstring("print(\x27EM_03 hex\x27)")
h()
local k = loadstring(string.char(112,114,105,110,116,40,39,69,77,95,48,52,39,41))
k()
print("EM_05 end")
