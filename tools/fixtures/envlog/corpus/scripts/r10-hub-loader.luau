-- Realistic: a hub loader that loadstrings a payload fetched from a code host.
-- The runner answers every request with fixtures/hub_payload.lua (fake_http).
local url = "https://raw.githubusercontent.com/rove-corpus/fake-hub/main/loader.lua"
local src = game:HttpGet(url, true)
local fn, err = loadstring(src, "=CorpusHub")
if not fn then warn("hub failed", err) return end
local hub = fn()
if type(hub) == "table" and hub.init then
	hub.init({theme = "dark"})
end
print("hub ready")
