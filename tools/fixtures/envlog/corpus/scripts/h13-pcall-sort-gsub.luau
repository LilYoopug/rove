-- Hostile: logged calls made inside callbacks of C functions (H7). The outer pcall/sort/gsub must
-- not be marked errored and must keep their results.
local lp = game:GetService("Players").LocalPlayer
local function scriptFn(a)
	getgenv().InPcall = a
	return a * 2
end
print(pcall(scriptFn, 21))
local t = {5, 3, 9, 1}
table.sort(t, function(x, y)
	getgenv().SortCalls = (getgenv().SortCalls or 0) + 1
	return x < y
end)
print(table.concat(t, ","))
local s = ("a-b-c"):gsub("%a", function(c)
	writefile("gsub_" .. c .. ".txt", c)
	return c:upper()
end)
print(s)
print(xpcall(function() return lp.Name end, debug.traceback))
print(pcall(pcall, error, "nested"))
print(select("#", pcall(function() return 1, nil, 3 end)))
