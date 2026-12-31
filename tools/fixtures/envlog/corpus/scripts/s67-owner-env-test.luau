-- Environment Logger Test Script
print("[ENV TEST] Starting")

-- 1. Global environment
local env = getfenv()
env.ENV_LOGGER_TEST = "Hello World"
print(env.ENV_LOGGER_TEST)

-- 2. Standard library calls
local result = math.sqrt(144)
local str = string.upper("env logger")
local tbl = {10, 20, 30}

table.insert(tbl, 40)
print(result, str, tbl[4])

-- 3. Roblox services
local Players = game:GetService("Players")
local Workspace = game:GetService("Workspace")
local RunService = game:GetService("RunService")

print(Players.Name)
print(Workspace.Name)
print(RunService:IsClient())

-- 4. Instance creation
local part = Instance.new("Part")
part.Name = "EnvLoggerTest"
part.Size = Vector3.new(4, 4, 4)
part.Position = Vector3.new(0, 10, 0)
part.Anchored = true
part.Transparency = 0.5
part.Parent = Workspace

-- 5. Property indexing
print(part.Name)
print(part.Position)
print(part.Parent)

-- 6. Metamethods
local proxy = setmetatable({}, {
    __index = function(self, key)
        print("__index:", key)
        return "TestValue"
    end,

    __newindex = function(self, key, value)
        print("__newindex:", key, value)
        rawset(self, key, value)
    end,

    __call = function(self, ...)
        print("__call:", ...)
        return true
    end
})

print(proxy.UnknownKey)
proxy.TestKey = 123
proxy("TestArgument")

-- 7. Protected calls
local success, err = pcall(function()
    error("Intentional test error")
end)

print(success, err)

-- 8. Task scheduling
task.spawn(function()
    print("Spawned task")
end)

task.wait(0.1)

-- 9. Nested functions
local function outer(a)
    return function(b)
        return a + b
    end
end

print(outer(10)(20))

-- 10. Cleanup
part:Destroy()
env.ENV_LOGGER_TEST = nil

print("[ENV TEST] Finished")
