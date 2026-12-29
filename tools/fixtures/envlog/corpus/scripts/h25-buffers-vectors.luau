-- Hostile: buffer, vector and every datatype the converter must render (4.3).
local b = buffer.create(1024)
buffer.writestring(b, 0, "buffer payload")
buffer.writeu32(b, 100, 0xdeadbeef)
local be = Instance.new("BindableEvent")
be:Fire(b, vector and vector.create and vector.create(1, 2, 3))
be:Fire(Vector3.new(1, 2, 3), Vector2.new(4, 5), Vector3int16.new(1, 2, 3), CFrame.Angles(0, math.pi, 0),
	Color3.fromHex("#ff8800"), BrickColor.new("Bright red"), UDim.new(0.5, 3), UDim2.new(1, 2, 3, 4),
	Rect.new(0, 0, 10, 10), Ray.new(Vector3.zero, Vector3.one), NumberRange.new(1, 2),
	NumberSequence.new(0, 1), ColorSequence.new(Color3.new(1, 0, 0)), TweenInfo.new(1, Enum.EasingStyle.Sine),
	Faces.new(Enum.NormalId.Top), Axes.new(Enum.Axis.X), PhysicalProperties.new(1, 0.3, 0.5),
	DateTime.fromUnixTimestamp(0), Region3.new(Vector3.zero, Vector3.one), Font.fromEnum(Enum.Font.Gotham),
	Enum.KeyCode.E, Enum.Material.Neon, RaycastParams.new(), OverlapParams.new(), Random.new(1), newproxy())
getgenv().Buf = b
writefile("buf.bin", buffer.tostring(b))
print(buffer.len(b))
