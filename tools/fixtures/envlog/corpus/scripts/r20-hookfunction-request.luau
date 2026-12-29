-- Realistic: hooks request to log/forward everything, then calls request (and an alias).
local captured = {}
local oldRequest
oldRequest = hookfunction(request, function(opts)
	table.insert(captured, opts.Url)
	return oldRequest(opts)
end)
request({Url = "https://example.com/api/corpus?x=1", Method = "GET"})
http_request({Url = "https://example.com/api/corpus?x=2", Method = "GET"})
print("captured", #captured)
