-- Loader through request(): the body (a Prometheus Vmify payload, fixtures/obf_payload_prom.lua)
-- is compiled with a chunk name, checked, run under pcall, and its library used through a
-- method value (lib.new(...), win.Tab(win, ...)) the way loaders written for any executor do.
local res = (syn and syn.request or http_request or request)({Url = "https://example.com/hub/latest.lua", Method = "GET"})
local fn, err = loadstring(res.Body, "=hub")
if not fn then
	warn("load failed", err)
	return
end
local ok, Lib = pcall(fn)
print("LD_08 loaded", ok, type(Lib))
local new = Lib.new
local win = new("ReqHub")
local tab = win.Tab
tab(win, "Settings")
print("LD_09 end")
