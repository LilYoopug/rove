-- Surface (code loading): loadstring of literals (shown as text), a ModuleScript require, a failing load.
local f = loadstring("return 1 + 1")
print(f())
local g, err = loadstring("this is not lua")
print(g, err ~= nil)
local h = loadstring("local a, b = ... return a .. b", "=named-chunk")
print(h("x", "y"))
local mod = Instance.new("ModuleScript")
mod.Name = "CorpusModule"
mod.Parent = workspace
local ok, res = pcall(require, mod)
print("require", ok, res)
