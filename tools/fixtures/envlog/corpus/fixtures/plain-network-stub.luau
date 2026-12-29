-- plain mode only (never in envlog or compare runs): answer HTTP and WebSocket like the env log
-- sandbox does (§6.1), so a script runs to its end on a worker without the env logger.
do
	local function reply() return {StatusCode = 200, StatusMessage = "OK", Success = true, Headers = {}, Body = ""} end
	local seen = {}
	local function stub(f, with)
		if type(f) == "function" and not seen[f] then seen[f] = true; pcall(hookfunction, f, with) end
	end
	stub(rawget(getgenv(), "request"), function() return reply() end)
	stub(rawget(getgenv(), "http_request"), function() return reply() end)
	if syn then stub(syn.request, function() return reply() end) end
	if http then stub(http.request, function() return reply() end) end
	stub(rawget(getgenv(), "httpget"), function() return "" end)
	for _, m in ipairs({"HttpGet", "HttpGetAsync", "HttpPost", "HttpPostAsync"}) do
		local ok, f = pcall(function() return game[m] end)
		if ok then stub(f, function() return "" end) end
	end
	local http_methods = {HttpGet = true, HttpGetAsync = true, HttpPost = true, HttpPostAsync = true}
	local old
	old = hookmetamethod(game, "__namecall", function(self, ...)
		if self == game and http_methods[getnamecallmethod()] then return "" end
		return old(self, ...)
	end)
	local function fake_socket()
		local msg, close = Instance.new("BindableEvent"), Instance.new("BindableEvent")
		return {OnMessage = msg.Event, OnClose = close.Event, Send = function() end, Close = function() close:Fire() end}
	end
	for _, name in ipairs({"WebSocket", "websocket", "Websocket", "ws"}) do
		local lib = getfenv(0)[name]
		if type(lib) == "table" and lib.connect then
			if not pcall(function() lib.connect = fake_socket end) then stub(lib.connect, fake_socket) end
		end
	end
end
