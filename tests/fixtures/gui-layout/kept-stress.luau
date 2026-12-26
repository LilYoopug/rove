-- Reads every layout value of several GUI trees after each of many changes.
-- Run with ROVE_GUI_LAYOUT_CACHE=check: each read is laid out both from what
-- earlier reads kept and from nothing, and has to come out the same.
local core = game:GetService("CoreGui")
local rs = game:GetService("ReplicatedStorage")
local ws = workspace
local out = {}
local function emit(case, text)
    out[#out + 1] = case .. "=" .. text
    writefile("kept.txt", table.concat(out, "\n") .. "\n")
end
local A = Enum.AutomaticSize
local function new(class, props, parent)
    local o = Instance.new(class)
    for k, v in pairs(props or {}) do o[k] = v end
    o.Parent = parent
    return o
end
local function fmt(n)
    if n ~= n then return "nan" end
    return string.format("%.2f", n)
end

-- Tree A: on screen.
local sgA = new("ScreenGui", { Name = "A", IgnoreGuiInset = true }, core)
local listF = new("Frame", { Name = "List", Size = UDim2.new(0, 300, 0, 0), Position = UDim2.new(0, 10, 0, 10), AutomaticSize = A.Y }, sgA)
local listL = new("UIListLayout", { Padding = UDim.new(0, 4), SortOrder = Enum.SortOrder.LayoutOrder }, listF)
local listP = new("UIPadding", { PaddingTop = UDim.new(0, 5), PaddingLeft = UDim.new(0, 7) }, listF)
local rows = {}
for i = 1, 6 do
    local row = new("Frame", { Name = "Row" .. i, Size = UDim2.new(1, 0, 0, 18), AutomaticSize = A.Y, LayoutOrder = i }, listF)
    new("UIPadding", { PaddingTop = UDim.new(0, 2) }, row)
    new("TextLabel", { Name = "T", Size = UDim2.new(1, 0, 0, 0), AutomaticSize = A.Y, TextWrapped = true, TextSize = 14, Text = "Row " .. i .. " " .. string.rep("words and more ", i % 3 + 1) }, row)
    rows[i] = row
end
local gridF = new("Frame", { Name = "Grid", Size = UDim2.new(0, 260, 0, 0), Position = UDim2.new(0, 330, 0, 10), AutomaticSize = A.Y }, sgA)
local gridL = new("UIGridLayout", { CellSize = UDim2.new(0.3, 0, 0, 40) }, gridF)
local cells = {}
for i = 1, 5 do cells[i] = new("TextLabel", { Name = "Cell" .. i, Text = "Cell " .. i, TextScaled = true }, gridF) end
local scroll = new("ScrollingFrame", { Name = "Scroll", Size = UDim2.new(0, 200, 0, 120), Position = UDim2.new(0, 610, 0, 10), CanvasSize = UDim2.new(0, 0, 0, 0), AutomaticCanvasSize = A.Y }, sgA)
local scrollL = new("UIListLayout", { Padding = UDim.new(0, 3) }, scroll)
local srows = {}
for i = 1, 5 do srows[i] = new("TextLabel", { Name = "S" .. i, Size = UDim2.new(1, 0, 0, 30 + i * 4), Text = "Scroll row " .. i }, scroll) end
local scaled = new("Frame", { Name = "Scaled", Size = UDim2.new(0, 100, 0, 50), Position = UDim2.new(0, 10, 0, 300) }, sgA)
local scaledS = new("UIScale", { Scale = 1.5 }, scaled)
local scaledC = new("TextLabel", { Size = UDim2.new(0.5, 0, 0.5, 0), Text = "Hello", TextSize = 14 }, scaled)
local limited = new("Frame", { Name = "Limited", Size = UDim2.new(0, 400, 0, 300), Position = UDim2.new(0, 200, 0, 300) }, sgA)
local limitedC = new("UISizeConstraint", { MaxSize = Vector2.new(150, 100) }, limited)
local square = new("Frame", { Name = "Square", Size = UDim2.new(0, 120, 0, 60), Position = UDim2.new(0, 400, 0, 300) }, sgA)
local squareC = new("UIAspectRatioConstraint", { AspectRatio = 1 }, square)
local fitted = new("TextLabel", { Name = "Fitted", Size = UDim2.new(0, 120, 0, 40), Position = UDim2.new(0, 560, 0, 300), Text = "Fitted text here", TextScaled = true }, sgA)
local fittedC = new("UITextSizeConstraint", { MaxTextSize = 18, MinTextSize = 6 }, fitted)
local flexF = new("Frame", { Name = "Flex", Size = UDim2.new(0, 300, 0, 30), Position = UDim2.new(0, 10, 0, 400) }, sgA)
local flexL = new("UIListLayout", { FillDirection = Enum.FillDirection.Horizontal, Padding = UDim.new(0, 2) }, flexF)
pcall(function() flexL.HorizontalFlex = Enum.UIFlexAlignment.Fill end)
local flexItems = {}
for i = 1, 3 do
    local it = new("Frame", { Name = "Fx" .. i, Size = UDim2.new(0, 40, 1, 0) }, flexF)
    local ok, fi = pcall(function() return new("UIFlexItem", { FlexMode = Enum.UIFlexMode.Grow }, it) end)
    flexItems[i] = ok and fi or nil
end
local pagesF = new("Frame", { Name = "Pages", Size = UDim2.new(0, 200, 0, 80), Position = UDim2.new(0, 330, 0, 400) }, sgA)
local pagesL = new("UIPageLayout", { Animated = false }, pagesF)
local pages = {}
for i = 1, 3 do pages[i] = new("Frame", { Name = "Page" .. i, Size = UDim2.new(1, 0, 1, 0) }, pagesF) end
local tableF = new("Frame", { Name = "Table", Size = UDim2.new(0, 200, 0, 80), Position = UDim2.new(0, 560, 0, 400) }, sgA)
local tableL = new("UITableLayout", {}, tableF)
for r = 1, 2 do
    local tr = new("Frame", { Name = "Tr" .. r, Size = UDim2.new(1, 0, 0, 30) }, tableF)
    for c = 1, 2 do new("TextLabel", { Name = "Td" .. c, Size = UDim2.new(0, 50 + c * 10, 0, 20 + r * 5), Text = "c" .. r .. c }, tr) end
end
local folderA = new("Folder", { Name = "FolderA" }, sgA)
local inFolder1 = new("Frame", { Name = "InFolder1", Size = UDim2.new(0.2, 0, 0.1, 0), Position = UDim2.new(0, 800, 0, 10) }, folderA)
local inFolder2 = new("TextLabel", { Name = "InFolder2", Size = UDim2.new(0, 80, 0, 20), Position = UDim2.new(0, 800, 0, 90), Text = "in a folder" }, folderA)
local host = new("Frame", { Name = "Host", Size = UDim2.new(0, 150, 0, 100), Position = UDim2.new(0, 800, 0, 200) }, sgA)
local folderH = new("Folder", { Name = "FolderH" }, host)
local inHost = new("Frame", { Name = "InHost", Size = UDim2.new(0.5, 0, 0.5, 0), Position = UDim2.new(0, 5, 0, 5) }, folderH)
local nested = new("ScreenGui", { Name = "Nested" }, host)
local nestedF = new("Frame", { Name = "NestedF", Size = UDim2.new(0.5, 0, 0.5, 0) }, nested)
local nestedT = new("TextLabel", { Size = UDim2.new(0, 60, 0, 20), Text = "nested" }, nestedF)
-- One of every kind that has colours of its own.
local looks = new("Frame", { Name = "Looks", Size = UDim2.new(0, 260, 0, 0), Position = UDim2.new(0, 10, 0, 460), AutomaticSize = A.Y }, sgA)
new("UIListLayout", { Padding = UDim.new(0, 2) }, looks)
local lookImage = new("ImageLabel", { Name = "Image", Size = UDim2.new(1, 0, 0, 20) }, looks)
local lookImageButton = new("ImageButton", { Name = "ImageButton", Size = UDim2.new(1, 0, 0, 20) }, looks)
local lookButton = new("TextButton", { Name = "Button", Size = UDim2.new(1, 0, 0, 0), AutomaticSize = A.Y, Text = "Press", TextSize = 14 }, looks)
local lookBox = new("TextBox", { Name = "Box", Size = UDim2.new(1, 0, 0, 0), AutomaticSize = A.Y, Text = "", PlaceholderText = "type here", TextSize = 14 }, looks)
local lookGroup = new("CanvasGroup", { Name = "Group", Size = UDim2.new(1, 0, 0, 24) }, looks)
local lookInGroup = new("TextLabel", { Name = "InGroup", Size = UDim2.new(0.5, 0, 1, 0), Text = "grouped", TextScaled = true }, lookGroup)

-- Tree B: on screen too.
local sgB = new("ScreenGui", { Name = "B" }, core)
local bF = new("Frame", { Name = "BF", Size = UDim2.new(0.5, 0, 0.5, 0), Position = UDim2.new(0, 20, 0, 20) }, sgB)
local bL = new("UIListLayout", {}, bF)
local bRows = {}
for i = 1, 3 do bRows[i] = new("TextLabel", { Name = "B" .. i, Size = UDim2.new(1, 0, 0, 20), Text = "b row " .. i }, bF) end

-- A layer and bare objects kept in ReplicatedStorage, in Folders.
local f1 = new("Folder", { Name = "F1" }, rs)
local f2 = new("Folder", { Name = "F2" }, f1)
local sgC = new("ScreenGui", { Name = "C" }, f2)
local cF = new("Frame", { Name = "CF", Size = UDim2.new(0.5, 10, 0, 0), AutomaticSize = A.Y }, sgC)
new("UIListLayout", {}, cF)
local cT = new("TextLabel", { Name = "CT", Size = UDim2.new(1, 0, 0, 0), AutomaticSize = A.Y, TextWrapped = true, Text = "kept in storage " .. string.rep("and long ", 12) }, cF)
local tmpl = new("Frame", { Name = "Tmpl", Size = UDim2.new(0.5, 100, 0, 40) }, f1)
local tmplT = new("TextLabel", { Name = "TmplT", Size = UDim2.new(1, 0, 1, 0), Text = "template" }, tmpl)
local tmpl2 = new("Frame", { Name = "Tmpl2", Size = UDim2.new(0, 30, 0, 30) }, f2)

-- An object that never had a parent.
local lone = new("Frame", { Name = "Lone", Size = UDim2.new(0.5, 40, 0.5, 30), Position = UDim2.new(0, 3, 0, 4) }, nil)
local loneC = new("TextLabel", { Size = UDim2.new(0.5, 0, 0.5, 0), Text = "lone child" }, lone)

-- GUI objects in a Model, and layers on parts.
local model = new("Model", { Name = "GuiModel" }, ws)
local mF1 = new("Frame", { Name = "MF1", Size = UDim2.new(0.5, 100, 0.5, 40), Position = UDim2.new(0, 9, 0, 9) }, model)
local mF2 = new("Frame", { Name = "MF2", Size = UDim2.new(0, 70, 0, 20) }, model)
local mC = new("TextLabel", { Size = UDim2.new(0.5, 0, 1, 0), Text = "in a model" }, mF1)
local m2 = new("Model", { Name = "Holder" }, ws)
local p1 = new("Part", { Name = "P1", Size = Vector3.new(4, 2, 1), Anchored = true }, m2)
local bill = new("BillboardGui", { Name = "Bill", Size = UDim2.new(0, 200, 0, 50) }, p1)
local billF = new("Frame", { Size = UDim2.new(0.5, 0, 1, 0) }, bill)
local billT = new("TextLabel", { Size = UDim2.new(1, 0, 0.5, 0), Text = "billboard", TextScaled = true }, billF)
local p2 = new("Part", { Name = "P2", Size = Vector3.new(6, 3, 1), Anchored = true }, ws)
local surf = new("SurfaceGui", { Name = "Surf", SizingMode = Enum.SurfaceGuiSizingMode.PixelsPerStud, PixelsPerStud = 50 }, p2)
local surfF = new("Frame", { Size = UDim2.new(0.5, 0, 0.5, 0) }, surf)
local surfT = new("TextLabel", { Size = UDim2.new(1, 0, 1, 0), Text = "surface", TextWrapped = true }, surfF)
local p3 = new("Part", { Name = "P3", Size = Vector3.new(10, 8, 2), Anchored = true }, ws)
local extras = {}
for i = 1, 8 do extras[i] = new("Part", { Name = "X" .. i, Anchored = true, Position = Vector3.new(i, 5, 0) }, ws) end

local roots = { sgA, sgB, sgC, f1, lone, model, bill, surf, nested }
-- Objects read whether or not a root still holds them.
local held = { rows[1], rows[2], rows[3], cells[1], srows[1], inFolder1, inHost, nestedF, nestedT, bRows[1], bRows[2], cT, tmpl, tmplT, loneC, mF1, mF2, mC, billF, billT, surfF, surfT, scaledC, fitted }

local reads = 0
local function v2(v) return fmt(v.X) .. "," .. fmt(v.Y) end
local function read(o, yield)
    local s
    if o:IsA("GuiBase2d") then
        s = v2(o.AbsoluteSize) .. "@" .. v2(o.AbsolutePosition)
        reads += 2
        if o:IsA("TextLabel") or o:IsA("TextButton") or o:IsA("TextBox") then
            s ..= "t" .. v2(o.TextBounds) .. (o.TextFits and "y" or "n")
            reads += 2
        end
        if o:IsA("ScrollingFrame") then
            s ..= "c" .. v2(o.AbsoluteCanvasSize) .. "w" .. v2(o.AbsoluteWindowSize) .. "p" .. v2(o.CanvasPosition)
            reads += 3
        end
    elseif o:IsA("UIGridLayout") then
        s = "g" .. v2(o.AbsoluteContentSize) .. v2(o.AbsoluteCellSize) .. v2(o.AbsoluteCellCount)
        reads += 3
    elseif o:IsA("UIGridStyleLayout") then
        s = "l" .. v2(o.AbsoluteContentSize)
        reads += 1
    end
    if yield and reads % 48 < 4 then task.wait() end
    return s
end
-- A digest of every reading: the sum of a hash of each, and how many.
local function digest(parts)
    local h, n = 0, 0
    for _, p in ipairs(parts) do
        n += 1
        local x = 0
        for i = 1, #p do x = (x * 31 + string.byte(p, i)) % 1000003 end
        h = (h + x * (n % 97 + 1)) % 1000000007
    end
    return n .. ":" .. h
end
local step = 0
local function sweep(name, yield)
    local parts = {}
    local function take(o)
        local ok, s = pcall(read, o, yield)
        if not ok then s = "ERR " .. tostring(s) end
        if s then parts[#parts + 1] = s end
    end
    for _, r in ipairs(roots) do
        take(r)
        for _, d in ipairs(r:GetDescendants()) do take(d) end
    end
    for _, o in ipairs(held) do take(o) end
    step += 1
    emit(string.format("s%03d.%s", step, name), digest(parts) .. " " .. (parts[1] or "") .. " | " .. (parts[#parts] or ""))
end
-- A change, then everything read: at once, and after every fourth change
-- again once a frame has gone by.
local changes = 0
local function change(name, f)
    local ok, err = pcall(f)
    if not ok then emit(string.format("e%03d.%s", step + 1, name), tostring(err)) end
    sweep(name, true)
    changes += 1
    if changes % 4 == 0 then
        task.wait()
        sweep(name .. ".frame", true)
    end
end

sweep("first", true)
task.wait()
sweep("again", true)

-- Nothing that layout reads.
change("partsMove", function() for i, p in ipairs(extras) do p.CFrame = CFrame.new(i, 9, 3) end end)
change("partsRecolor", function() for _, p in ipairs(extras) do p.Color = Color3.new(1, 0, 0); p.Transparency = 0.5 end end)
change("partsResize", function() for _, p in ipairs(extras) do p.Size = Vector3.new(2, 2, 2); p.Name = "Y" end end)
change("partsNew", function() for i = 1, 8 do new("Part", { Anchored = true }, ws) end end)
change("holderRenamed", function() m2.Name = "Holder2"; model.Name = "GuiModel2"; f1.Name = "F1b" end)
change("workspaceWritten", function() ws.Gravity = 100 end)
change("coloursWritten", function()
    for _, row in ipairs(rows) do
        row.BackgroundColor3 = Color3.new(0, 1, 0); row.BackgroundTransparency = 0.5; row.BorderColor3 = Color3.new(1, 0, 1)
        row.T.TextColor3 = Color3.new(1, 1, 0); row.T.TextTransparency = 0.25
        row.T.TextStrokeColor3 = Color3.new(0, 0, 1); row.T.TextStrokeTransparency = 0.5
    end
    scroll.ScrollBarImageColor3 = Color3.new(1, 0, 0); scroll.ScrollBarImageTransparency = 0.5
    for _, image in ipairs({ lookImage, lookImageButton }) do
        image.ImageColor3 = Color3.new(0.5, 0, 0); image.ImageTransparency = 0.4; image.BackgroundTransparency = 1
    end
    for _, text in ipairs({ lookButton, lookBox, lookInGroup }) do
        text.TextColor3 = Color3.new(0, 0.5, 0); text.TextTransparency = 0.3; text.TextStrokeTransparency = 0; text.BackgroundColor3 = Color3.new(0, 0, 0.5)
    end
    lookBox.PlaceholderColor3 = Color3.new(0.3, 0.3, 0.3)
    lookGroup.GroupColor3 = Color3.new(0.9, 0.9, 0.9); lookGroup.GroupTransparency = 0.5
end)

-- Writes to members.
change("rowText", function() rows[2].T.Text = "Changed to something quite a lot longer than it was before, so it wraps" end)
change("rowHidden", function() rows[3].Visible = false end)
change("colourThenSize", function() rows[1].BackgroundTransparency = 0.1; rows[1].Size = UDim2.new(1, 0, 0, 25) end)
change("sizeThenColour", function() rows[1].Size = UDim2.new(1, 0, 0, 31); rows[1].BackgroundTransparency = 0.2 end)
change("colourBetweenSizes", function() rows[2].Size = UDim2.new(1, 0, 0, 27); rows[1].BackgroundTransparency = 0.3; rows[2].T.TextTransparency = 0.6; rows[1].Size = UDim2.new(1, 0, 0, 36) end)
change("rowOrder", function() rows[5].LayoutOrder = 0 end)
change("listSortName", function() listL.SortOrder = Enum.SortOrder.Name; rows[1].Name = "Zed" end)
change("listPadding", function() listL.Padding = UDim.new(0, 9) end)
change("listHorizontal", function() listL.FillDirection = Enum.FillDirection.Horizontal end)
change("listVertical", function() listL.FillDirection = Enum.FillDirection.Vertical end)
change("paddingChanged", function() listP.PaddingLeft = UDim.new(0.1, 3) end)
change("paddingDestroyed", function() listP:Destroy() end)
change("paddingAdded", function() listP = new("UIPadding", { PaddingRight = UDim.new(0, 30) }, listF) end)
change("rowAdded", function() rows[7] = new("Frame", { Name = "Row7", Size = UDim2.new(1, 0, 0, 33), LayoutOrder = 3 }, listF) end)
change("rowChildAdded", function() new("Frame", { Size = UDim2.new(0, 10, 0, 70) }, rows[4]) end)
change("rowDestroyed", function() rows[6]:Destroy() end)
change("rowToB", function() rows[5].Parent = bF end)
change("rowBack", function() rows[5].Parent = listF end)
change("rowToNil", function() rows[4].Parent = nil end)
change("rowFromNil", function() rows[4].Parent = listF end)
change("layerScaleAdded", function() scaledS.Parent = sgA end)
change("layerScaleChanged", function() scaledS.Scale = 0.75 end)
change("layerScaleBack", function() scaledS.Parent = scaled end)
change("scaleDestroyed", function() scaledS:Destroy() end)
change("maxSize", function() limitedC.MaxSize = Vector2.new(90, 60) end)
change("maxSizeOneAxis", function() limitedC.MaxSize = Vector2.new(math.huge, 60) end)
change("maxSizeUnlimited", function() limitedC.MaxSize = Vector2.new(math.huge, math.huge) end)
change("maxSizeOther", function() limitedC.MaxSize = Vector2.new(120, math.huge) end)
change("maxSizeGone", function() limitedC.Parent = nil end)
change("aspect", function() squareC.AspectRatio = 2 end)
change("textMax", function() fittedC.MaxTextSize = 11 end)
change("textMaxGone", function() fittedC:Destroy() end)
change("fittedText", function() fitted.Text = "A much longer piece of text that has to shrink" end)
change("cellSize", function() gridL.CellSize = UDim2.new(0, 60, 0, 25) end)
change("cellAdded", function() cells[6] = new("TextLabel", { Text = "Cell 6" }, gridF) end)
change("gridToList", function() gridL:Destroy(); new("UIListLayout", { Padding = UDim.new(0, 1) }, gridF) end)
change("scrollTo", function() scroll.CanvasPosition = Vector2.new(0, 40) end)
change("scrollRowTaller", function() srows[2].Size = UDim2.new(1, 0, 0, 200) end)
change("canvasFixed", function() scroll.AutomaticCanvasSize = A.None; scroll.CanvasSize = UDim2.new(0, 0, 0, 500) end)
change("scrollBar", function() scroll.ScrollBarThickness = 20 end)
change("flexMode", function() if flexItems[2] then flexItems[2].FlexMode = Enum.UIFlexMode.None end end)
change("flexItemGone", function() if flexItems[1] then flexItems[1]:Destroy() end end)
change("pageJump", function() pagesL:JumpToIndex(1) end)
change("pageGone", function() pages[1]:Destroy() end)
change("pageSize", function() pagesF.Size = UDim2.new(0, 240, 0, 90) end)
change("tableCell", function() tableF.Tr1.Td2.Size = UDim2.new(0, 120, 0, 44) end)
change("tableGone", function() tableL:Destroy() end)

-- Folders and layers inside.
change("folderToB", function() folderA.Parent = sgB end)
change("folderInFrame", function() folderA.Parent = bF end)
change("folderBack", function() folderA.Parent = sgA end)
change("hostFolderOut", function() folderH.Parent = sgA end)
change("intoFolder", function() scaled.Parent = folderH end)
change("hostSize", function() host.Size = UDim2.new(0, 300, 0, 200) end)
change("nestedChild", function() nestedF.Size = UDim2.new(0.25, 0, 0.25, 0) end)
change("nestedOut", function() nested.Parent = core end)
change("nestedIn", function() nested.Parent = host end)
change("nestedInFolder", function() nested.Parent = folderA end)

-- Trees kept in storage.
change("storedText", function() cT.Text = "short" end)
change("templateSize", function() tmpl.Size = UDim2.new(0, 77, 0, 33) end)
change("template2Size", function() tmpl2.Size = UDim2.new(0, 31, 0, 32) end)
change("templateCloned", function() local c = tmpl:Clone(); c.Name = "Cloned"; c.Parent = sgA; held[#held + 1] = c end)
change("storedFolderToCore", function() f1.Parent = core end)
change("storedFolderToNil", function() f1.Parent = nil end)
change("storedInNil", function() cF.Size = UDim2.new(0.25, 0, 0, 0); tmplT.Text = "changed outside" end)
change("storedFolderBack", function() f1.Parent = rs end)
change("innerFolderOut", function() f2.Parent = rs end)
change("layerOut", function() sgC.Parent = nil end)
change("layerOnScreen", function() sgC.Parent = core end)
change("layerInsets", function() sgC.IgnoreGuiInset = true end)
change("layerStored", function() sgC.Parent = f2 end)

-- No parent at all.
change("loneSize", function() lone.Size = UDim2.new(0, 55, 0, 66) end)
change("loneChild", function() new("Frame", { Size = UDim2.new(1, 0, 0, 5) }, lone) end)
change("loneParented", function() lone.Parent = bF end)
change("loneUnparented", function() lone.Parent = nil end)
change("loneMoved", function() lone.Position = UDim2.new(0, 50, 0, 60) end)

-- In a Model, and layers on parts.
change("modelFrame", function() mF1.Size = UDim2.new(0, 222, 0, 111) end)
change("modelSibling", function() mF2.Size = UDim2.new(0, 71, 0, 21) end)
change("modelNewFrame", function() held[#held + 1] = new("Frame", { Size = UDim2.new(0, 5, 0, 6) }, model) end)
change("modelList", function() new("UIListLayout", { Padding = UDim.new(0, 8) }, model) end)
change("modelIntoGui", function() model.Parent = host end)
change("modelToNil", function() model.Parent = nil end)
change("modelBack", function() model.Parent = ws end)
change("billSize", function() bill.Size = UDim2.new(0, 300, 0, 80) end)
change("billHolderStored", function() m2.Parent = rs end)
change("billHolderBack", function() m2.Parent = ws end)
change("billPartOut", function() p1.Parent = nil end)
change("billPartBack", function() p1.Parent = m2 end)
change("billToScreen", function() bill.Parent = core end)
change("billToPart", function() bill.Parent = p1 end)
change("surfPartSize", function() p2.Size = Vector3.new(8, 4, 1) end)
change("surfFace", function() surf.Face = Enum.NormalId.Top end)
change("surfPixels", function() surf.PixelsPerStud = 20 end)
change("surfAdornee", function() surf.Adornee = p3 end)
change("surfAdorneeSize", function() p3.Size = Vector3.new(12, 6, 2) end)
change("surfAdorneeMoved", function() p3.CFrame = CFrame.new(0, 50, 0); p3.Color = Color3.new(0, 1, 0) end)
change("surfAdorneeGone", function() p3:Destroy() end)
change("surfNoAdornee", function() surf.Adornee = nil end)
change("surfFixed", function() surf.SizingMode = Enum.SurfaceGuiSizingMode.FixedSize; surf.CanvasSize = Vector2.new(640, 480) end)
change("surfPartGone", function() p2.Parent = nil end)

-- The layers themselves.
change("insetsOff", function() sgA.IgnoreGuiInset = false end)
change("insetsMode", function() sgA.ScreenInsets = Enum.ScreenInsets.DeviceSafeInsets end)
change("layerDisabled", function() sgA.Enabled = false end)
change("layerToStorage", function() sgA.Parent = rs end)
change("layerToNil", function() sgA.Parent = nil end)
change("layerChangedOut", function() listF.Size = UDim2.new(0, 280, 0, 0); rows[2].T.Text = "out here" end)
change("layerBack", function() sgA.Parent = core end)
change("bDestroyed", function() sgB:Destroy() end)
change("chatIcon", function() game:GetService("StarterGui"):SetCoreGuiEnabled(Enum.CoreGuiType.Chat, false) end)
change("partsAgain", function() for i, p in ipairs(extras) do p.CFrame = CFrame.new(i, 1, 1); p.Anchored = false end end)

emit("reads", tostring(reads))
writefile("kept.txt", table.concat(out, "\n") .. "\nDONE")
print(table.concat(out, "\n"))
