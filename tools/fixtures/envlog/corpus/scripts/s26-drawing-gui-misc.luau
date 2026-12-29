-- Surface (Drawing and GUI): Drawing objects of each type, render properties, cleardrawcache, gethui.
local kinds = {"Line", "Text", "Image", "Circle", "Square", "Quad", "Triangle"}
local objs = {}
for _, k in ipairs(kinds) do
	local ok, o = pcall(Drawing.new, k)
	if ok then o.Visible = true; table.insert(objs, o) end
end
if isrenderobj then print(isrenderobj(objs[1]), isrenderobj({})) end
if setrenderproperty then pcall(setrenderproperty, objs[1], "Color", Color3.new(0, 1, 0)) end
if getrenderproperty then print(pcall(getrenderproperty, objs[1], "Color")) end
local hui = gethui()
local sg = Instance.new("ScreenGui"); sg.Name = "HiddenUI"; sg.Parent = hui
print(#objs, hui and hui.ClassName)
if cleardrawcache then cleardrawcache() end
