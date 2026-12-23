//! Script writes read back as on a real 0.751 Mac client (sweeps of 23 Dec 2026):
//! conversions, bounds, ignored writes and rewritten values.
use super::{frame_phases, scheduler, world, write_rules};
use mlua::Lua;
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

fn setup() -> (Lua, world::WorldRef) {
    let snapshot = json!({
        "version": 1,
        "sequence": 0,
        "services": {"Workspace": "ws", "RunService": "run", "Players": "players", "Lighting": "light"},
        "nodes": [
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{"Gravity":196.2}},
            {"id":"run","class_name":"RunService","name":"RunService","parent":"game"},
            {"id":"players","class_name":"Players","name":"Players","parent":"game"},
            {"id":"light","class_name":"Lighting","name":"Lighting","parent":"game"}
        ]
    });
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&snapshot, None).unwrap()));
    crate::rust_host::install_bindings(&lua, &ctx).unwrap();
    frame_phases::install_world(&ctx);
    (lua, ctx)
}

/// Runs `body` (which returns one string) and gives that string. `fmt(v)` prints a
/// number, Vector2 or Vector3 with "%.6g" components.
fn eval(body: &str) -> String {
    let (lua, _ctx) = setup();
    let prelude = r#"
        local function fmt(v)
            if type(v) == "number" then return string.format("%.6g", v) end
            if typeof(v) == "Vector2" then return string.format("%.6g,%.6g", v.X, v.Y) end
            return string.format("%.6g,%.6g,%.6g", v.X, v.Y, v.Z)
        end
    "#;
    lua.load(format!("{prelude}\n{body}")).eval::<String>().unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn int32_conversion_truncates_and_saturates_like_the_mac_client() {
    // Real 0.751 (arm64): NaN is 0, out-of-range values saturate.
    assert_eq!(super::enums::roblox_int32(f64::NAN), 0);
    assert_eq!(super::enums::roblox_int32(-3e9), i32::MIN);
    assert_eq!(super::enums::roblox_int32(1e15), i32::MAX);
    assert_eq!(super::enums::roblox_int32(2.9), 2);
    assert_eq!(super::enums::roblox_int32(-2.9), -2);
    let out = eval(
        r#"
        local f = Instance.new("Frame")
        local r = {}
        for _, v in {0/0, -3e9, 1e15, 2.9, -2.9, 2^31} do
            f.ZIndex = v
            table.insert(r, tostring(f.ZIndex))
        end
        return table.concat(r, " ")
    "#,
    );
    assert_eq!(out, "0 -2147483648 2147483647 2 -2 2147483647");
}

#[test]
fn int64_rounds_half_away_from_zero_and_saturates() {
    assert_eq!(write_rules::convert("int64", 2.5), 3.0);
    assert_eq!(write_rules::convert("int64", -2.5), -3.0);
    assert_eq!(write_rules::convert("int64", 3.7), 4.0);
    assert_eq!(write_rules::convert("int64", -3.7), -4.0);
    assert_eq!(write_rules::convert("int64", 1e300), 9.223372036854776e18);
    assert_eq!(write_rules::convert("int64", f64::NAN), 0.0);
    assert_eq!(write_rules::convert("float", 0.1), 0.1f32 as f64);
    assert_eq!(write_rules::convert("double", 0.1), 0.1);
}

#[test]
fn float_bounds_are_float32_and_nan_follows_each_property() {
    let out = eval(
        r#"
        local r = {}
        local c = Instance.new("Camera")
        c.FieldOfView = 1e300; table.insert(r, c.FieldOfView)   -- infinite: clamped
        c.FieldOfView = 30; c.FieldOfView = 0/0; table.insert(r, c.FieldOfView) -- NaN kept out
        local h = Instance.new("Humanoid")
        h.WalkSpeed = 0/0; table.insert(r, h.WalkSpeed)          -- NaN is the lower bound
        h.WalkSpeed = math.huge; table.insert(r, h.WalkSpeed)    -- unbounded above
        h.WalkSpeed = -5; table.insert(r, h.WalkSpeed)
        local a = Instance.new("AudioCompressor")
        a.Attack = 0; table.insert(r, string.format("%.17g", a.Attack))  -- float32 bound
        local w = Instance.new("WrapLayer")
        w.Puffiness = 0/0; table.insert(r, tostring(w.Puffiness ~= w.Puffiness))
        return table.concat(r, " ", 1, 2) .. " " .. tostring(r[3]) .. " " .. tostring(r[4])
            .. " " .. tostring(r[5]) .. " " .. r[6] .. " " .. r[7]
    "#,
    );
    assert_eq!(out, "120 30 0 inf 0 9.9999997473787516e-05 true");
}

#[test]
fn whole_and_clamped_rules() {
    let out = eval(
        r#"
        local r = {}
        local t = Instance.new("TextLabel")
        for _, v in {0, 2.9, 1e300, 0/0, -4} do t.TextSize = v; table.insert(r, t.TextSize) end
        local u = Instance.new("UIAspectRatioConstraint")
        local ok, e = pcall(function() u.AspectRatio = -1 end)
        table.insert(r, e)
        local d = Instance.new("TextLabel")
        d.LineHeight = 9; table.insert(r, d.LineHeight)
        return table.concat(r, "|")
    "#,
    );
    // TextSize: (number as int32) clamped to 1..100, so NaN is 1 and -4 is 1.
    assert!(out.starts_with("1|2|100|1|1|"), "{out}");
    assert!(out.contains("set to a non-positive value"), "{out}");
    assert!(out.ends_with("|3"), "{out}");
}

#[test]
fn clock_time_and_time_of_day_parse_like_the_real_client() {
    let out = eval(
        r#"
        local L = game:GetService("Lighting")
        local r = {}
        L.ClockTime = 23.99999; table.insert(r, string.format("%.15g", L.ClockTime))
        L.ClockTime = 25; table.insert(r, L.ClockTime)
        L.ClockTime = 0/0; table.insert(r, L.ClockTime)
        for _, s in {"25:00:00", "12:30", "-1:00:00", "12:61:07", "7", "1:2:3:4", "42"} do
            L.TimeOfDay = s; table.insert(r, L.TimeOfDay)
        end
        for _, s in {" 3:00:00", "abc", ""} do
            local ok, e = pcall(function() L.TimeOfDay = s end)
            table.insert(r, tostring(e):match("bad lexical cast") or tostring(e):match("basic_string") or tostring(e))
        end
        return table.concat(r, " ")
    "#,
    );
    assert_eq!(
        out,
        "23.9997215270996 0 0 01:00:00 12:30:00 23:00:00 13:01:07 07:00:00 01:02:03 18:00:00 \
         bad lexical cast bad lexical cast basic_string"
    );
}

#[test]
fn part_color_packs_channels_into_one_int() {
    let byte = |c: [f32; 3]| write_rules::pack_color(c[0], c[1], c[2]).map(|v| (v * 255.0).round() as i32);
    assert_eq!(byte([1.5, -0.5, 0.25]), [126, 129, 255]);
    assert_eq!(byte([-0.1, 0.5, 0.5]), [231, 255, 255]);
    assert_eq!(byte([0.5, 0.5, 2.0]), [127, 127, 254]);
    assert_eq!(byte([0.5, 2.0, 0.5]), [127, 254, 127]);
    assert_eq!(byte([f32::NAN, 0.5, 0.5]), [0, 127, 127]);
    assert_eq!(byte([-1.0, -1.0, -1.0]), [1, 255, 255]);
    assert_eq!(byte([0.0039, 0.004, 0.0041]), [0, 1, 1]);
    let out = eval(
        r#"
        local p = Instance.new("Part")
        p.Color = Color3.new(1.5, -0.5, 0.25)
        local s = Instance.new("SurfaceAppearance")
        s.Color = Color3.new(1.5, -0.5, 0.25)
        local b = function(c) return tostring(math.floor(c * 255 + 0.5)) end
        return b(p.Color.R) .. "," .. b(p.Color.G) .. "," .. b(p.Color.B) .. " "
            .. string.format("%g,%g,%g", s.Color.R, s.Color.G, s.Color.B)
    "#,
    );
    assert_eq!(out, "126,129,255 1,0,0.25");
}

#[test]
fn sizes_clamp_per_class_and_terrain_ignores_writes() {
    let out = eval(
        r#"
        local p = Instance.new("Part")
        p.Size = Vector3.new(1e6, 2e-7, -4096.5)
        local t = Instance.new("TrussPart")
        t.Size = Vector3.new(1.5, -2.25, 3)
        local a = fmt(t.Size)
        t.Size = Vector3.new(1e6, 1, 1)
        return fmt(p.Size) .. "|" .. a .. "|" .. fmt(t.Size)
    "#,
    );
    assert_eq!(out, "2048,0.001,0.001|2,2,3|512,2,2");
    assert!(write_rules::ignored("Terrain", "Size") && write_rules::ignored("Terrain", "CFrame"));
    assert!(!write_rules::ignored("Part", "Size"));
}

#[test]
fn directions_normalize_in_float32_and_zero_follows_each_property() {
    let unit = write_rules::normalized([1e6f32, 2e-7, -4096.5]).unwrap();
    assert_eq!(unit[1], 1.99998316e-13);
    let unit = write_rules::normalized([0f32, -2.25, 3.0]).unwrap();
    assert_eq!(unit[2], 0.800000072);
    assert!(write_rules::normalized([0f32; 3]).is_none());
    let out = eval(
        r#"
        local r = {}
        local lv = Instance.new("LinearVelocity")
        lv.LineDirection = Vector3.new(0, 0, 2); table.insert(r, fmt(lv.LineDirection))
        lv.LineDirection = Vector3.zero; table.insert(r, fmt(lv.LineDirection))
        lv.SecondaryTangentAxis = Vector3.new(1.5, -2.25, 3); table.insert(r, fmt(lv.SecondaryTangentAxis))
        local t = Instance.new("Tool")
        t.GripRight = Vector3.zero; table.insert(r, fmt(t.GripRight))
        local att = Instance.new("Attachment")
        att.Axis = Vector3.new(0, 0, 1)
        att.Axis = Vector3.zero; table.insert(r, fmt(att.Axis))
        local v = Instance.new("ViewportFrame")
        v.LightDirection = Vector3.zero; table.insert(r, fmt(v.LightDirection))
        local ap = Instance.new("AlignPosition")
        ap.MaxAxesForce = Vector3.new(1.5, -2.25, 3); table.insert(r, fmt(ap.MaxAxesForce))
        local f = Instance.new("Frame")
        f.AnchorPoint = Vector2.new(1.5, -2.25); table.insert(r, fmt(f.AnchorPoint))
        local ui = Instance.new("UIDragDetector")
        ui.DragAxis = Vector2.zero; table.insert(r, fmt(ui.DragAxis))
        return table.concat(r, "|")
    "#,
    );
    assert_eq!(out, "0,0,1|0,0,1|0,-0.6,0.8|1,0,0|0,0,1|-1,-1,-1|1.5,0,3|1,0|1,0");
}

#[test]
fn align_orientation_keeps_its_primary_axis() {
    let out = eval(
        r#"
        local a = Instance.new("AlignOrientation")
        a.SecondaryAxis = Vector3.new(1.5, -2.25, 3)
        local s = a.SecondaryAxis
        a.PrimaryAxis = Vector3.zero
        return fmt(s) .. " " .. fmt(a.PrimaryAxis)
    "#,
    );
    assert_eq!(out, "0,-0.6,0.8 1,0,0");
}

#[test]
fn ignored_and_rewritten_writes() {
    let out = eval(
        r#"
        local r = {}
        local c = Instance.new("Camera")
        c.ProjectionType = Enum.ProjectionType.Orthographic; table.insert(r, c.ProjectionType.Name)
        local p = Instance.new("Part")
        local form = p.FormFactor
        p.FormFactor = Enum.FormFactor.Plate; table.insert(r, tostring(p.FormFactor == form))
        p.CollisionGroup = "Grp"; p.CollisionGroup = ""; table.insert(r, p.CollisionGroup)
        local h = Instance.new("HumanoidDescription")
        h.HatAccessory = "RoveWR"; table.insert(r, "[" .. h.HatAccessory .. "]")
        h.HatAccessory = "12,34"; table.insert(r, h.HatAccessory)
        local l = Instance.new("LocalizationTable")
        l.SourceLocaleId = "En-US"; table.insert(r, l.SourceLocaleId)
        local d = Instance.new("Decal")
        d.Texture = "http://www.roblox.com/asset/?id=54321"; table.insert(r, d.Texture)
        local i = Instance.new("ImageLabel")
        i.Image = "http://www.roblox.com/asset/?id=54321"; table.insert(r, i.Image)
        local u = Instance.new("UnionOperation")
        u.RenderFidelity = Enum.RenderFidelity.Precise
        u.RenderFidelity = Enum.RenderFidelity.Performance; table.insert(r, u.RenderFidelity.Name)
        local ok, e = pcall(function() game:GetService("TestService").Sandboxed = true end)
        table.insert(r, tostring(e))
        return table.concat(r, "|")
    "#,
    );
    assert_eq!(
        out,
        "Perspective|true|Grp|[]|12,34|en-us|rbxassetid://54321|http://www.roblox.com/asset/?id=54321\
         |Precise|Sandboxed cannot be changed on a TestService"
    );
}

#[test]
fn stored_script_values_win_over_computed_reads() {
    let out = eval(
        r#"
        local r = {}
        local g = game:GetService("GuiService")
        table.insert(r, tostring(g.TouchControlsEnabled))
        g.TouchControlsEnabled = false; table.insert(r, tostring(g.TouchControlsEnabled))
        local b = Instance.new("TextBox")
        b.Text = "RoveWR7"
        table.insert(r, tostring(b.SelectionStart))
        b.SelectionStart = 7; table.insert(r, tostring(b.SelectionStart))
        b.SelectionStart = 12345; table.insert(r, tostring(b.SelectionStart))
        local cam = Instance.new("Camera")
        cam.HeadScale = -2.5; table.insert(r, tostring(cam.HeadScale))
        local hum = Instance.new("Humanoid")
        hum.Health = 0; hum.Health = 7.5; table.insert(r, tostring(hum.Health))
        hum.MaxHealth = math.huge; table.insert(r, tostring(hum.MaxHealth))
        hum.Health = 0/0; table.insert(r, tostring(hum.Health ~= hum.Health))
        local players = game:GetService("Players")
        players.RespawnTime = -3.5; table.insert(r, tostring(players.RespawnTime))
        local lv = Instance.new("LinearVelocity")
        lv.LineVelocity = math.huge; table.insert(r, tostring(lv.LineVelocity))
        local sc = Instance.new("UISizeConstraint")
        sc.MinSize = Vector2.new(1.5, -2.25); table.insert(r, fmt(sc.MinSize))
        return table.concat(r, "|")
    "#,
    );
    assert_eq!(out, "true|false|-1|7|8|-2.5|7.5|inf|true|-3.5|inf|1.5,-2.25");
}

#[test]
fn rules_checked_in_the_last_real_client_probe() {
    // Real 0.751 client, 23 Dec 2026 (place 192800).
    let accessory = |text: &str| write_rules::string("HumanoidDescription", "HatAccessory", text);
    assert_eq!(accessory("12, 34"), Some(Some("12,34".into())));
    assert_eq!(accessory("12,abc"), Some(Some("12".into())));
    assert_eq!(accessory("1,,2"), Some(Some("1,2".into())));
    assert_eq!(accessory("+4"), Some(Some("4".into())));
    assert_eq!(accessory("007"), Some(Some("7".into())));
    assert_eq!(accessory("-3"), Some(Some(String::new())));
    assert_eq!(accessory("12,34"), None);
    let texture = |text: &str| write_rules::string("Decal", "Texture", text);
    assert_eq!(texture("https://www.roblox.com/asset/?id=54321"), Some(Some("rbxassetid://54321".into())));
    assert_eq!(texture("http://www.roblox.com/asset?id=7"), Some(Some("rbxassetid://7".into())));
    assert_eq!(texture("http://www.roblox.com/asset/?id=12x"), Some(Some("rbxassetid://12x".into())));
    assert_eq!(texture("http://www.roblox.com/asset/?id="), None);
    assert_eq!(texture("rbxassetid://5"), None);
    let out = eval(
        r#"
        local r = {}
        for _, v in {9, 10, 11, 1000, -5, 2^31} do
            local h = Instance.new("BoxHandleAdornment")
            h.ZIndex = 5
            h.ZIndex = v
            table.insert(r, tostring(h.ZIndex))
        end
        return table.concat(r, " ")
    "#,
    );
    assert_eq!(out, "9 10 5 5 -5 5");
}
