-- Real-client probe: RichText with TextScaled, font size tags and UITextSizeConstraint; MaxVisibleGraphemes,
-- TextTruncate, LineHeight, TextBox placeholder, spaces and newlines, TextSize limits, ContentText.
-- Objects are kept in locals (no .Parent reads). No :Connect, no HttpGet, no endless yields.
local NAME = "gui13.txt"
local out = {}
local function emit(s)
	table.insert(out, s)
	pcall(writefile, NAME, table.concat(out, "\n"))
end
local function try(name, f)
	local ok, a = pcall(f)
	emit(name .. "=" .. tostring(ok) .. " " .. tostring(a))
end
local hui
do
	local ok, h = pcall(function() return gethui() end)
	if ok and typeof(h) == "Instance" then hui = h else hui = game:GetService("CoreGui") end
end
local sg = Instance.new("ScreenGui"); sg.ResetOnSpawn = false; sg.IgnoreGuiInset = true; sg.Parent = hui
local S, V = UDim2.new, Vector2.new
local A = Enum.AutomaticSize
local LONG = "Hello there this is a longer line of text for the label"
local function rect(g) return tostring(g.AbsolutePosition) .. " " .. tostring(g.AbsoluteSize) end
local function tl(w, h, text, size, cls)
	local t = Instance.new(cls or "TextLabel")
	t.Size = S(0, w, 0, h); t.Position = S(0, 0, 0, 0)
	t.Text = text or "Hello"; t.TextSize = size or 14; t.Font = Enum.Font.SourceSans
	t.Parent = sg
	return t
end
local function info(t) return "b=" .. tostring(t.TextBounds) .. " f=" .. tostring(t.TextFits) end
local function flags(t) return "scaled=" .. tostring(t.TextScaled) .. " wrapped=" .. tostring(t.TextWrapped) .. " ts=" .. tostring(t.TextSize) end
local function cons(t, min, max)
	local c = Instance.new("UITextSizeConstraint")
	if max then c.MaxTextSize = max end
	if min then c.MinTextSize = min end
	c.Parent = t
	return c
end
emit("screen=" .. tostring(workspace.CurrentCamera.ViewportSize))
-- R: the steps of an old test, one at a time.
try("R1.steps", function()
	local t = tl(300, 80, "Hello world", 20); t.TextWrapped = false
	local s = "plain " .. info(t) .. " " .. flags(t)
	t.TextScaled = true; local c = cons(t, 10, 25)
	s = s .. " / scaled 10..25 " .. info(t) .. " " .. flags(t)
	t.RichText = true; t.Text = '<font size="40">Hi</font>'
	s = s .. " / rich font40 " .. info(t)
	t.TextScaled = false; c.MaxTextSize = 10
	s = s .. " / unscaled max10 " .. info(t) .. " " .. flags(t)
	t.TextScaled = true; t.Size = S(0, 1, 0, 1)
	s = s .. " / scaled 1x1 " .. info(t)
	t:Destroy(); return s
end)
local function rich(w, h, text, size, scaled, min, max, wrapped)
	local t = tl(w, h, text, size); t.RichText = true
	if wrapped ~= nil then t.TextWrapped = wrapped end
	if scaled then t.TextScaled = true end
	if min or max then cons(t, min, max) end
	local s = info(t); t:Destroy(); return s
end
try("R2.unscaledFontTag", function()
	local F40 = '<font size="40">Hi</font>'
	return "ts20 " .. rich(300, 80, F40, 20) .. " / ts20 max10 " .. rich(300, 80, F40, 20, false, nil, 10) .. " / ts20 max30 " .. rich(300, 80, F40, 20, false, nil, 30)
		.. " / ts20 min30 " .. rich(300, 80, F40, 20, false, 30, nil) .. " / ts20 min50 " .. rich(300, 80, F40, 20, false, 50, nil) .. " / ts14 " .. rich(300, 80, F40, 14)
		.. " / plain Hi ts40 " .. rich(300, 80, "Hi", 40) .. " / plain Hi ts20 " .. rich(300, 80, "Hi", 20) .. " / plain Hi ts20 max10 " .. rich(300, 80, "Hi", 20, false, nil, 10)
end)
try("R3.unscaledMixed", function()
	local M = 'A<font size="40">B</font>C'
	local s = "ts20 " .. rich(300, 80, M, 20) .. " / ts20 max10 " .. rich(300, 80, M, 20, false, nil, 10) .. " / ts20 min30 " .. rich(300, 80, M, 20, false, 30, nil)
		.. " / ts10 " .. rich(300, 80, M, 10) .. " / font7 ts20 " .. rich(300, 80, 'A<font size="7">B</font>C', 20) .. " / plain ABC ts20 " .. rich(300, 80, "ABC", 20)
	local t = tl(300, 80, M, 20); t.RichText = true; local u = Instance.new("UIScale"); u.Scale = 2; u.Parent = t
	s = s .. " / ts20 scale2 " .. info(t); u.Scale = 0.5; s = s .. " / ts20 scale.5 " .. info(t); t:Destroy()
	return s
end)
try("R4.scaledFontTag", function()
	local F40, F7, M = '<font size="40">Hi</font>', '<font size="7">Hi</font>', 'A<font size="40">B</font>C'
	return "font40 300x80 " .. rich(300, 80, F40, 20, true) .. " / font7 300x80 " .. rich(300, 80, F7, 20, true) .. " / plain Hi 300x80 " .. rich(300, 80, "Hi", 20, true)
		.. " / font40 300x80 max25 " .. rich(300, 80, F40, 20, true, 10, 25) .. " / font7 300x80 max25 " .. rich(300, 80, F7, 20, true, 10, 25) .. " / plain Hi 300x80 max25 " .. rich(300, 80, "Hi", 20, true, 10, 25)
		.. " / mixed 300x80 " .. rich(300, 80, M, 20, true) .. " / mixed 300x200 " .. rich(300, 200, M, 20, true) .. " / mixed 300x80 max25 " .. rich(300, 80, M, 20, true, 10, 25)
		.. " / mixed 300x80 ts40 " .. rich(300, 80, M, 40, true) .. " / mixed 300x80 ts10 " .. rich(300, 80, M, 10, true) .. " / plain ABC 300x80 " .. rich(300, 80, "ABC", 20, true)
		.. " / font40 60x30 " .. rich(60, 30, F40, 20, true) .. " / mixed 60x30 " .. rich(60, 30, M, 20, true) .. " / mixed 20x20 " .. rich(20, 20, M, 20, true)
end)
try("R5.scaledLines", function()
	local function plain(w, h, text, scaled)
		local t = tl(w, h, text, 14); if scaled then t.TextScaled = true end; local s = info(t); t:Destroy(); return s
	end
	return "rich br 300x200 " .. rich(300, 200, "Hello<br/>World", 14, true) .. " / rich newline 300x200 " .. rich(300, 200, "Hello\nWorld", 14, true)
		.. " / plain newline 300x200 " .. plain(300, 200, "Hello\nWorld", true) .. " / plain newline 300x60 " .. plain(300, 60, "Hello\nWorld", true)
		.. " / rich br unscaled " .. rich(300, 200, "Hello<br/>World", 14) .. " / plain newline unscaled " .. plain(300, 200, "Hello\nWorld")
		.. " / rich long 100x100 " .. rich(100, 100, LONG, 14, true) .. " / plain long 100x100 " .. plain(100, 100, LONG, true)
		.. " / rich bold long 100x100 " .. rich(100, 100, "<b>" .. LONG .. "</b>", 14, true) .. " / rich long 100x100 wrapped unscaled " .. rich(100, 100, LONG, 14, false, nil, nil, true)
end)
try("R6.contentText", function()
	local function ct(text, isRich)
		local t = tl(300, 80, text, 14); t.RichText = isRich ~= false; local s = "[" .. t.ContentText .. "] " .. info(t); t:Destroy(); return s
	end
	return "bold " .. ct("<b>Hi</b> there") .. " / not rich " .. ct("<b>Hi</b> there", false) .. " / unclosed " .. ct("<b>Hello") .. " / bad size " .. ct('<font size="abc">Hi</font>')
		.. " / escapes " .. ct("&lt;b&gt; &amp; &quot;") .. " / br " .. ct("a<br/>b") .. " / unknown tag " .. ct("<zz>Hi</zz>") .. " / stray close " .. ct("Hi</b>")
		.. " / color " .. ct('<font color="#ff0000">Hi</font>') .. " / upper " .. ct("<uc>Hi</uc>") .. " / small caps " .. ct("<sc>Hi</sc>") .. " / comment " .. ct("a<!--x-->b")
		.. " / stroke " .. ct('<stroke thickness="2">Hi</stroke>') .. " / italic " .. ct("<i>Hi</i>") .. " / underline " .. ct("<u>Hi</u>") .. " / strike " .. ct("<s>Hi</s>")
end)
-- M: other text properties.
try("M1.maxVisibleGraphemes", function()
	local t = tl(200, 50, "Hello", 14)
	local s = "default " .. tostring(t.MaxVisibleGraphemes) .. " " .. info(t)
	for _, n in ipairs({ 2, 0, -1, -5, 100 }) do t.MaxVisibleGraphemes = n; s = s .. " / " .. n .. " reads " .. tostring(t.MaxVisibleGraphemes) .. " " .. info(t) end
	t.MaxVisibleGraphemes = 2; t.TextScaled = true; s = s .. " / scaled 2 " .. info(t)
	t.TextScaled = false; t.Size = S(0, 0, 0, 0); t.AutomaticSize = A.XY; s = s .. " / auto 2 " .. rect(t) .. " " .. info(t)
	t:Destroy(); return s
end)
try("M2.truncate", function()
	local function one(w, h, wrapped, mode, text)
		local t = tl(w, h, text or LONG, 14); t.TextWrapped = wrapped; t.TextTruncate = mode; local s = info(t); t:Destroy(); return s
	end
	local T = Enum.TextTruncate
	return "none 100x20 " .. one(100, 20, false, T.None) .. " / atEnd 100x20 " .. one(100, 20, false, T.AtEnd) .. " / split 100x20 " .. one(100, 20, false, T.SplitWord)
		.. " / atEnd wrapped 100x20 " .. one(100, 20, true, T.AtEnd) .. " / atEnd wrapped 100x40 " .. one(100, 40, true, T.AtEnd) .. " / split wrapped 100x40 " .. one(100, 40, true, T.SplitWord)
		.. " / none wrapped 100x40 " .. one(100, 40, true, T.None) .. " / atEnd fits 400x20 " .. one(400, 20, false, T.AtEnd) .. " / atEnd Hello 10x20 " .. one(10, 20, false, T.AtEnd, "Hello")
end)
try("M3.lineHeight", function()
	local function one(lh, text, w, h, wrapped, scaled)
		local t = tl(w or 200, h or 100, text or "Hello\nWorld", 14); if wrapped then t.TextWrapped = true end
		local ok, e = pcall(function() t.LineHeight = lh end)
		if scaled then t.TextScaled = true end
		local s = (ok and "" or "ERR " .. tostring(e) .. " ") .. "reads " .. tostring(t.LineHeight) .. " " .. info(t); t:Destroy(); return s
	end
	return "1 " .. one(1) .. " / 2 " .. one(2) .. " / 0.5 " .. one(0.5) .. " / 1.5 " .. one(1.5) .. " / 3 " .. one(3) .. " / 4 " .. one(4) .. " / 0 " .. one(0) .. " / -1 " .. one(-1)
		.. " / 1.25 one line " .. one(1.25, "Hello") .. " / 2 one line " .. one(2, "Hello") .. " / 1.5 long wrapped 100x100 " .. one(1.5, LONG, 100, 100, true)
		.. " / 2 long wrapped 100x50 " .. one(2, LONG, 100, 50, true) .. " / 2 scaled 200x100 " .. one(2, "Hello\nWorld", 200, 100, false, true) .. " / 1.1 three " .. one(1.1, "a\nb\nc")
end)
try("M4.textBox", function()
	local b = tl(200, 50, "", 14, "TextBox")
	local s = "empty " .. info(b) .. " " .. flags(b) .. " clear=" .. tostring(b.ClearTextOnFocus) .. " multi=" .. tostring(b.MultiLine) .. " placeholder=[" .. b.PlaceholderText .. "]"
	b.PlaceholderText = "Type something here"; s = s .. " / placeholder " .. info(b)
	b.Text = "Hi"; s = s .. " / Hi " .. info(b)
	b.Text = ""; b.TextScaled = true; s = s .. " / scaled placeholder " .. info(b) .. " " .. flags(b)
	b.TextWrapped = false; s = s .. " / unwrapped " .. flags(b)
	b.Text = "a\nb"; s = s .. " / single line a\\nb [" .. b.Text:gsub("\n", "\\n") .. "] " .. info(b)
	b.MultiLine = true; b.Text = "a\nb"; s = s .. " / multi a\\nb " .. info(b)
	b.Size = S(0, 0, 0, 0); b.AutomaticSize = A.XY; b.Text = ""; s = s .. " / auto placeholder " .. rect(b) .. " " .. info(b)
	b.PlaceholderText = ""; s = s .. " / auto empty " .. rect(b) .. " " .. info(b)
	b:Destroy(); return s
end)
try("M5.spaces", function()
	local function one(text, wrapped, w)
		local t = tl(w or 200, 50, text, 14); if wrapped then t.TextWrapped = true end; local s = tostring(t.TextBounds); t:Destroy(); return s
	end
	return "Hello " .. one("Hello") .. " / trailing3 " .. one("Hello   ") .. " / leading3 " .. one("   Hello") .. " / spaces3 " .. one("   ") .. " / space1 " .. one(" ") .. " / tab " .. one("\t")
		.. " / a tab b " .. one("a\tb") .. " / trailing newline " .. one("Hello\n") .. " / newline " .. one("\n") .. " / two newlines " .. one("\n\n") .. " / leading newline " .. one("\nHello")
		.. " / cr " .. one("a\rb") .. " / crlf " .. one("a\r\nb") .. " / nul " .. one("a\0b") .. " / wrapped trailing spaces 40 " .. one("Hello      ", true, 40) .. " / wrapped two words 40 " .. one("Hello      there", true, 40)
		.. " / nbsp " .. one("a\194\160b") .. " / zero width " .. one("a\226\128\139b") .. " / emoji " .. one("\240\159\152\128") .. " / accent " .. one("\195\169") .. " / cjk " .. one("\230\188\162")
end)
try("M6.textSizeLimits", function()
	local t = tl(400, 400, "Hello", 14); local s = ""
	for _, n in ipairs({ 0, 1, 0.5, 1.5, 14.7, 100, 101, 1000, -5, 1e9 }) do
		local ok, e = pcall(function() t.TextSize = n end)
		s = s .. tostring(n) .. (ok and "" or " ERR " .. tostring(e)) .. " reads " .. tostring(t.TextSize) .. " " .. tostring(t.TextBounds) .. " / "
	end
	local ok, e = pcall(function() t.TextSize = 0 / 0 end); s = s .. "nan " .. (ok and "" or "ERR " .. tostring(e) .. " ") .. "reads " .. tostring(t.TextSize) .. " " .. tostring(t.TextBounds)
	ok, e = pcall(function() t.TextSize = math.huge end); s = s .. " / inf " .. (ok and "" or "ERR " .. tostring(e) .. " ") .. "reads " .. tostring(t.TextSize) .. " " .. tostring(t.TextBounds)
	t:Destroy(); return s
end)
try("M7.constraintLimits", function()
	local t = tl(400, 400, "Hello", 14); local c = Instance.new("UITextSizeConstraint"); c.Parent = t
	local s = "default " .. tostring(c.MinTextSize) .. " " .. tostring(c.MaxTextSize)
	for _, p in ipairs({ { 0, 0 }, { -5, -5 }, { 50, 20 }, { 20, 50 }, { 1.5, 2.5 }, { 200, 300 }, { 1, 1000 } }) do
		local ok, e = pcall(function() c.MinTextSize = p[1]; c.MaxTextSize = p[2] end)
		s = s .. " / " .. p[1] .. "," .. p[2] .. (ok and "" or " ERR " .. tostring(e)) .. " reads " .. tostring(c.MinTextSize) .. " " .. tostring(c.MaxTextSize) .. " " .. tostring(t.TextBounds)
	end
	c.MinTextSize = 1; c.MaxTextSize = 100; t.TextScaled = true; s = s .. " / scaled 1..100 " .. tostring(t.TextBounds)
	c.MaxTextSize = 300; s = s .. " / scaled max300 reads " .. tostring(c.MaxTextSize) .. " " .. tostring(t.TextBounds)
	c.MinTextSize = 150; s = s .. " / scaled min150 reads " .. tostring(c.MinTextSize) .. " " .. tostring(t.TextBounds)
	t:Destroy(); return s
end)
try("M8.localized", function()
	local t = tl(200, 50, "Hello", 14)
	local s = "[" .. tostring(t.LocalizedText) .. "] auto=" .. tostring(t.AutoLocalize) .. " dir=" .. tostring(t.TextDirection) .. " trunc=" .. tostring(t.TextTruncate) .. " lh=" .. tostring(t.LineHeight)
		.. " mvg=" .. tostring(t.MaxVisibleGraphemes) .. " rich=" .. tostring(t.RichText) .. " otf=[" .. tostring(t.OpenTypeFeatures) .. "] err=[" .. tostring(t.OpenTypeFeaturesError) .. "]"
	t:Destroy(); return s
end)
try("M9.fontFace", function()
	local function one(face, text, size)
		local t = tl(400, 100, text or "Hello World", size or 20); local ok, e = pcall(function() t.FontFace = face end)
		local s = (ok and "" or "ERR " .. tostring(e) .. " ") .. tostring(t.Font) .. " " .. tostring(t.TextBounds); t:Destroy(); return s
	end
	local SS = "rbxasset://fonts/families/SourceSansPro.json"
	return "regular " .. one(Font.new(SS)) .. " / bold " .. one(Font.new(SS, Enum.FontWeight.Bold)) .. " / italic " .. one(Font.new(SS, Enum.FontWeight.Regular, Enum.FontStyle.Italic))
		.. " / light " .. one(Font.new(SS, Enum.FontWeight.Light)) .. " / semibold " .. one(Font.new(SS, Enum.FontWeight.SemiBold)) .. " / heavy " .. one(Font.new(SS, Enum.FontWeight.Heavy))
		.. " / thin (no such face) " .. one(Font.new(SS, Enum.FontWeight.Thin)) .. " / gotham " .. one(Font.new("rbxasset://fonts/families/GothamSSm.json")) .. " / gotham bold " .. one(Font.new("rbxasset://fonts/families/GothamSSm.json", Enum.FontWeight.Bold))
		.. " / missing family " .. one(Font.new("rbxasset://fonts/families/NoSuchFamily.json")) .. " / builder " .. one(Font.new("rbxasset://fonts/families/BuilderSans.json")) .. " / mono " .. one(Font.new("rbxasset://fonts/families/RobotoMono.json"))
end)
emit("DONE")
