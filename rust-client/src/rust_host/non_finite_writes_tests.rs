//! Writes of NaN, infinite and very large values, as a real 0.751 client
//! takes them (read 24 Dec 2026 in Work at a Pizza Place, probes nanpart and
//! nan2-nan6). Nothing here raises. A bad part frame puts the part at
//! (0, -1000000, 0) when it roots its assembly, and is ignored on any other
//! part of an assembly; bad velocities, impulses and sizes change nothing;
//! movers, WalkToPoint and filter lists take what they are given.

use super::scheduler;
use super::world::World;
use mlua::Lua;
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

fn run(source: &str) {
    let snapshot = json!({
        "version": 1,
        "sequence": 1,
        "services": {"Workspace": "ws"},
        "nodes": [
            {"id": "game", "class_name": "DataModel", "name": "game", "parent": null, "properties": {}, "server_owned": true},
            {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {}, "server_owned": true}
        ]
    });
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    crate::rust_host::install_bindings(&lua, &world).unwrap();
    lua.load(format!("{HELPERS}\n{source}")).exec().unwrap();
    let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

const HELPERS: &str = r#"
    nan, inf = 0 / 0, math.huge
    base = CFrame.new(-4300, 900, 4300)
    function part(anchored, parent)
        local p = Instance.new("Part")
        p.Anchored = anchored ~= false
        p.Size = Vector3.new(2, 2, 2)
        p.CFrame = base
        if parent ~= false then p.Parent = workspace end
        return p
    end
    -- A pair joined by a Weld (C0 4 studs along X) or a WeldConstraint, b 4
    -- studs from a; a anchored unless `free`. A free pair is rooted on b,
    -- the newer part.
    function pair(kind, free)
        local a, b = part(not free), part(false)
        b.CFrame = base * CFrame.new(4, 0, 0)
        local w
        if kind == "wc" then
            w = Instance.new("WeldConstraint")
        else
            w = Instance.new("Weld")
            w.C0 = CFrame.new(4, 0, 0)
        end
        w.Part0, w.Part1 = a, b
        w.Parent = a
        return a, b
    end
    function expect(got, want, label)
        assert(tostring(got) == want, label .. ": " .. tostring(got) .. " ~= " .. want)
    end
    FALLEN = "0, -1000000, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1"
    BASE = "-4300, 900, 4300, 1, 0, 0, 0, 1, 0, 0, 0, 1"
"#;

#[test]
fn cframe_text_names_bad_components_in_capitals() {
    run(r#"
        expect(CFrame.new(inf, -inf, 1), "INF, -INF, 1, 1, 0, 0, 0, 1, 0, 0, 0, 1", "inf")
        expect(CFrame.new(-nan, 0, 0), "NAN, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1", "negative nan")
        expect(CFrame.new(nan, 0, 0) * CFrame.new(1, 2, 3), "NAN, 2, 3, 1, 0, 0, 0, 1, 0, 0, 0, 1", "product")
        expect(CFrame.new(1e300, 1e-300, -0), "INF, 0, -0, 1, 0, 0, 0, 1, 0, 0, 0, 1", "float32 overflow")
        expect(CFrame.fromMatrix(Vector3.zero, Vector3.new(nan, 0, 0), Vector3.new(0, 1, 0)),
            "0, 0, 0, NAN, 0, 0, 0, 1, NAN, 0, 0, NAN", "matrix")
        -- Vector3 keeps lower case, Vector2 and UDim2 capitals.
        expect(Vector3.new(inf, -inf, nan), "inf, -inf, nan", "vector3")
        expect(Vector2.new(nan, inf), "NAN, INF", "vector2")
    "#);
}

#[test]
fn a_bad_frame_puts_a_lone_part_at_the_fallen_point() {
    run(r#"
        local cases = {
            {"CFrame", CFrame.new(nan, 5, 5)},
            {"CFrame", CFrame.new(inf, 2, 3)},
            {"CFrame", CFrame.new(1, 2, 3) * CFrame.Angles(0, nan, 0)},
            {"CFrame", CFrame.new(1e39, 0, 0)},
            {"Position", Vector3.new(nan, 5, 5)},
            {"Position", Vector3.new(1, 2, inf)},
            {"Orientation", Vector3.new(nan, 0, 0)},
            {"Rotation", Vector3.new(0, nan, 0)},
        }
        for i, case in ipairs(cases) do
            for _, anchored in ipairs({true, false}) do
                local p = part(anchored)
                p.CFrame = base * CFrame.Angles(0, 1, 0)
                p[case[1]] = case[2]
                expect(p.CFrame, FALLEN, case[1] .. " " .. i)
                p:Destroy()
            end
        end
        -- Outside the world too; the fallen frame then moves like any other.
        local loose = part(true, false)
        loose.CFrame = CFrame.new(nan, 0, 0)
        expect(loose.CFrame, FALLEN, "unparented")
        loose.CFrame = loose.CFrame + Vector3.new(1, 1, 1)
        expect(loose.CFrame, "1, -999999, 1, 1, 0, 0, 0, 1, 0, 0, 0, 1", "moved on")
        loose.Position = Vector3.new(5, 6, 7)
        expect(loose.CFrame, "5, 6, 7, 1, 0, 0, 0, 1, 0, 0, 0, 1", "set again")
        -- An attachment rides along.
        local holder = part()
        local att = Instance.new("Attachment")
        att.Position = Vector3.new(1, 2, 3)
        att.Parent = holder
        holder.CFrame = CFrame.new(nan, 0, 0)
        expect(att.WorldPosition, "1, -999998, 3", "attachment")
        -- PivotTo, BulkMoveTo and the model moves drop the part the same way.
        local p = part()
        p.PivotOffset = CFrame.new(0, 5, 0)
        p:PivotTo(CFrame.new(nan, 0, 0))
        expect(p.CFrame, FALLEN, "PivotTo with an offset")
        p.CFrame = base
        workspace:BulkMoveTo({p}, {CFrame.new(nan, 0, 0)})
        expect(p.CFrame, FALLEN, "BulkMoveTo")
        for _, move in ipairs({
            function(m) m:PivotTo(CFrame.new(nan, 0, 0)) end,
            function(m) m:MoveTo(Vector3.new(nan, 0, 0)) end,
            function(m) m:TranslateBy(Vector3.new(nan, 0, 0)) end,
            function(m) m.PrimaryPart = m:FindFirstChildOfClass("Part"); m:SetPrimaryPartCFrame(CFrame.new(nan, 0, 0)) end,
        }) do
            local m = Instance.new("Model")
            local q = part()
            q.Parent = m
            local r = part()
            r.CFrame = base * CFrame.new(4, 0, 0)
            r.Parent = m
            m.Parent = workspace
            move(m)
            expect(q.CFrame, FALLEN, "model part")
            expect(r.CFrame, FALLEN, "second loose model part")
            m:Destroy()
        end
    "#);
}

#[test]
fn a_bad_frame_moves_an_assembly_only_through_its_root() {
    run(r#"
        for _, kind in ipairs({"weld", "wc"}) do
            -- Anchored a roots the pair: a CFrame write to it carries b along.
            local a, b = pair(kind)
            assert(a.AssemblyRootPart == a)
            a.CFrame = CFrame.new(nan, 0, 0)
            expect(a.Position, "0, -1000000, 0", kind .. " root")
            expect(b.Position, "4, -1000000, 0", kind .. " follower")
            a:Destroy() b:Destroy()
            -- A write to b, which does not root the pair, is ignored.
            a, b = pair(kind)
            b.CFrame = CFrame.new(nan, 0, 0)
            expect(a.Position, "-4300, 900, 4300", kind .. " untouched root")
            expect(b.Position, "-4296, 900, 4300", kind .. " ignored")
            a:Destroy() b:Destroy()
            -- A free pair is rooted on b, the newer part.
            a, b = pair(kind, true)
            assert(a.AssemblyRootPart == b)
            a.CFrame = CFrame.new(nan, 0, 0)
            expect(b.Position, "-4296, 900, 4300", kind .. " free, ignored")
            b.CFrame = CFrame.new(nan, 0, 0)
            expect(a.Position, "-4, -1000000, 0", kind .. " free follower")
            expect(b.Position, "0, -1000000, 0", kind .. " free root")
            a:Destroy() b:Destroy()
        end
        -- Position, Orientation and Rotation rebase the root's joints: the
        -- welded part lands on the same point instead of following.
        for _, key in ipairs({"Position", "Orientation", "Rotation"}) do
            local a, b = pair("weld")
            a[key] = Vector3.new(0, nan, 0)
            expect(a.CFrame, FALLEN, key .. " root")
            expect(b.Position, "0, -1000000, 0", key .. " welded part")
            a:Destroy() b:Destroy()
            a, b = pair("weld")
            b[key] = Vector3.new(nan, 0, 0)
            expect(a.CFrame, BASE, key .. " non-root, root kept")
            expect(b.Position, "-4296, 900, 4300", key .. " non-root ignored")
            a:Destroy() b:Destroy()
        end
        -- PivotTo on the root carries the assembly; on another part it sends
        -- the root to the lowest float.
        local a, b = pair("weld")
        a:PivotTo(CFrame.new(nan, 0, 0))
        expect(a.CFrame, FALLEN, "PivotTo root")
        expect(b.Position, "4, -1000000, 0", "PivotTo follower")
        a:Destroy() b:Destroy()
        a, b = pair("weld")
        b:PivotTo(CFrame.new(nan, 0, 0))
        expect(a.Position, "0, -3.4028234663852886e+38, 0", "PivotTo non-root")
        expect(b.Position, "4, -3.4028234663852886e+38, 0", "PivotTo non-root follower")
        a:Destroy() b:Destroy()
        -- BulkMoveTo: the root's bad frame drops the pair, another part's is ignored.
        a, b = pair("weld")
        workspace:BulkMoveTo({b}, {CFrame.new(nan, 0, 0)})
        expect(a.CFrame, BASE, "BulkMoveTo non-root ignored")
        workspace:BulkMoveTo({a, b}, {CFrame.new(nan, 0, 0), CFrame.new(nan, 0, 0)})
        expect(a.CFrame, FALLEN, "BulkMoveTo root")
        expect(b.Position, "4, -1000000, 0", "BulkMoveTo follower")
        a:Destroy() b:Destroy()
        -- A model's welded pair falls through its root.
        for _, move in ipairs({
            function(m) m:PivotTo(CFrame.new(nan, 0, 0)) end,
            function(m) m:MoveTo(Vector3.new(nan, 0, 0)) end,
            function(m) m:TranslateBy(Vector3.new(nan, 0, 0)) end,
        }) do
            local m = Instance.new("Model")
            a, b = pair("weld")
            a.Parent = m
            b.Parent = m
            m.Parent = workspace
            move(m)
            expect(a.CFrame, FALLEN, "model root")
            expect(b.Position, "4, -1000000, 0", "model follower")
            m:Destroy()
        end
    "#);
}

#[test]
fn bad_velocities_impulses_and_sizes_change_nothing() {
    run(r#"
        local V = Vector3.new
        local p = part(false)
        p.AssemblyLinearVelocity = V(1, 2, 3)
        p.AssemblyLinearVelocity = V(nan, 5, 5)
        expect(p.AssemblyLinearVelocity, "1, 2, 3", "linear")
        p.Velocity = V(inf, 1, 1)
        expect(p.Velocity, "1, 2, 3", "legacy")
        p:ApplyImpulse(V(nan, 0, 0))
        expect(p.AssemblyLinearVelocity, "1, 2, 3", "impulse")
        p:ApplyImpulseAtPosition(V(1, 0, 0), V(nan, 0, 0))
        expect(p.AssemblyLinearVelocity, "1, 2, 3", "impulse at a bad point")
        expect(p:GetVelocityAtPosition(V(nan, 0, 0)), "nan, nan, nan", "velocity at a bad point")
        p.AssemblyAngularVelocity = V(1, 2, 3)
        p.AssemblyAngularVelocity = V(0, inf, 0)
        expect(p.AssemblyAngularVelocity, "1, 2, 3", "angular")
        p.RotVelocity = V(nan, 1, 1)
        expect(p.RotVelocity, "1, 2, 3", "legacy angular")
        p:ApplyAngularImpulse(V(nan, 0, 0))
        expect(p.AssemblyAngularVelocity, "1, 2, 3", "angular impulse")
        -- No bound below float32's own.
        p.AssemblyLinearVelocity = V(1e7, 0, 0)
        expect(p.AssemblyLinearVelocity, "10000000, 0, 0", "fast")
        p:Destroy()

        local s = part()
        s.Size = V(3, 4, 5)
        s.Size = V(nan, 1, 1)
        expect(s.Size, "3, 4, 5", "nan size")
        s.Size = V(1, -inf, 1)
        expect(s.Size, "3, 4, 5", "infinite size")
        s.Size = V(1e7, 1e30, 3)
        expect(s.Size, "2048, 2048, 3", "clamped size")
        local mesh = Instance.new("SpecialMesh")
        mesh.Parent = s
        mesh.Scale = V(inf, -inf, 2)
        expect(mesh.Scale, "0, 0, 2", "mesh scale")
        mesh.Scale = V(nan, 1, 1)
        expect(mesh.Scale, "0, 1, 1", "mesh scale nan")
        mesh.Offset = V(nan, 1, 1)
        expect(mesh.Offset, "nan, 1, 1", "mesh offset")
        s:Destroy()
    "#);
}

#[test]
fn big_finite_values_are_taken_and_angles_convert_in_float32() {
    run(r#"
        local V = Vector3.new
        local p = part()
        p.Position = V(5e6, -3e6, 2e7)
        expect(p.CFrame, "5000000, -3000000, 20000000, 1, 0, 0, 0, 1, 0, 0, 0, 1", "far")
        p.CFrame = base
        p.Orientation = V(1e7, 0, 0)
        expect(p.CFrame, "-4300, 900, 4300, 1, -0, 0, 0, 0.185748428, 0.982597351, -0, -0.982597351, 0.185748428", "1e7 degrees")
        expect(p.Orientation, "-79.29499816894531, 0, 0", "1e7 degrees read back")
        p.Orientation = V(0, 123456.7, 0)
        expect(p.CFrame, "-4300, 900, 4300, 0.918515801, -0, -0.395384252, 0, 1, -0, 0.395384252, 0, 0.918515801", "big yaw")
        expect(p.Orientation, "0, -23.290000915527344, 0", "big yaw read back")
        p.Orientation = V(0, 0, 0)
        p.Rotation = V(0, 0, 98765.4)
        expect(p.CFrame, "-4300, 900, 4300, -0.579244494, -0.815153837, 0, 0.815153837, -0.579244494, -0, 0, 0, 1", "big roll")
        expect(p.Rotation, "0, 0, 125.39700317382812", "big roll read back")
        p.Orientation = V(370, 0, 0)
        expect(p.Orientation, "10, 0, 0", "wrapped")
        p:Destroy()
        local m = Instance.new("Model")
        local q = part()
        q.Parent = m
        m.Parent = workspace
        m:MoveTo(V(3e6, 0, 0))
        expect(q.Position, "3000000, 0, 0", "far MoveTo")
        m:Destroy()
    "#);
}

#[test]
fn movers_and_walk_targets_take_bad_vectors() {
    run(r#"
        local V = Vector3.new
        local p = part(false)
        local bv = Instance.new("BodyVelocity")
        bv.Velocity = V(nan, 0, 0)
        bv.MaxForce = V(inf, inf, inf)
        bv.Parent = p
        expect(bv.Velocity, "nan, 0, 0", "BodyVelocity")
        expect(bv.MaxForce, "inf, inf, inf", "MaxForce")
        bv.Velocity = V(2e6, 0, 0)
        expect(bv.Velocity, "2000000, 0, 0", "fast BodyVelocity")
        local a0 = Instance.new("Attachment")
        a0.Parent = p
        local lv = Instance.new("LinearVelocity")
        lv.Attachment0 = a0
        lv.VectorVelocity = V(nan, 0, 0)
        lv.MaxForce = nan
        lv.Parent = p
        expect(lv.VectorVelocity, "nan, 0, 0", "VectorVelocity")
        expect(lv.MaxForce, "nan", "LinearVelocity MaxForce")
        p:Destroy()

        local m = Instance.new("Model")
        local h = Instance.new("Humanoid")
        h.Parent = m
        m.Parent = workspace
        h:Move(V(nan, 0, 0))
        expect(h.MoveDirection, "0, 0, 0", "Move")
        h:MoveTo(V(nan, 0, 0))
        expect(h.WalkToPoint, "nan, 0, 0", "MoveTo")
        m:Destroy()
    "#);
}

/// A received part whose frame holds NaN (as a joint can leave one on a real
/// client) is passed over by every spatial query instead of failing it.
#[test]
fn queries_pass_over_a_received_part_with_a_nan_frame() {
    let nan_frame = json!({"$cframe": {"position": [{"$number": "nan"}, 5, 0], "rotation": [1, 0, 0, 0, 1, 0, 0, 0, 1]}});
    let part = |id: &str, frame: serde_json::Value| json!({
        "id": id, "class_name": "Part", "name": id, "parent": "ws", "server_owned": true,
        "properties": {"CFrame": frame, "Size": {"$vector3": [4, 4, 4]}, "Anchored": true,
            "CanCollide": true, "CanQuery": true, "CanTouch": true, "Transparency": 0}
    });
    let snapshot = json!({
        "version": 1,
        "sequence": 1,
        "services": {"Workspace": "ws"},
        "nodes": [
            {"id": "game", "class_name": "DataModel", "name": "game", "parent": null, "properties": {}, "server_owned": true},
            {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {}, "server_owned": true},
            part("Broken", nan_frame),
            part("Floor", json!({"$cframe": {"position": [0, 0, 0], "rotation": [1, 0, 0, 0, 1, 0, 0, 0, 1]}}))
        ]
    });
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    crate::rust_host::install_bindings(&lua, &world).unwrap();
    lua.load(r#"
        local floor = workspace.Floor
        local hit = workspace:Raycast(Vector3.new(0, 50, 0), Vector3.new(0, -100, 0))
        assert(hit and hit.Instance == floor, tostring(hit and hit.Instance))
        for _, found in ipairs({
            workspace:GetPartBoundsInBox(CFrame.new(), Vector3.new(1e4, 1e4, 1e4)),
            workspace:GetPartBoundsInRadius(Vector3.zero, 1e4),
            workspace:GetPartsInPart(floor),
        }) do
            for _, p in ipairs(found) do
                assert(p ~= workspace.Broken, "a NaN part is met")
            end
        end
        assert(workspace:Blockcast(CFrame.new(0, 50, 0), Vector3.new(1, 1, 1), Vector3.new(0, -100, 0)).Instance == floor)
        assert(workspace:Spherecast(Vector3.new(0, 50, 0), 1, Vector3.new(0, -100, 0)).Instance == floor)
    "#).exec().unwrap();
}

#[test]
fn a_bad_model_scale_is_ignored() {
    run(r#"
        local m = Instance.new("Model")
        local p = part()
        p.Parent = m
        m.Parent = workspace
        m:ScaleTo(nan)
        m:ScaleTo(inf)
        assert(m:GetScale() == 1, tostring(m:GetScale()))
        expect(p.Size, "2, 2, 2", "size")
        assert(not pcall(function() m:ScaleTo(0) end))
    "#);
}

/// Real 0.751 client, 24 Dec 2026, probe nan7: GUI values, ranges, keypoints,
/// damage, Debris lifetimes and tweens all take NaN and infinities without
/// error, and what they keep reads back.
#[test]
fn gui_values_ranges_and_lifetimes_keep_bad_numbers() {
    run(r#"
        local f = Instance.new("Frame")
        f.Size = UDim2.new(nan, 0, 1, 0)
        expect(f.Size, "{NAN, 0}, {1, 0}", "size")
        expect(f.Size, "{NAN, 0}, {1, 0}", "size read twice")
        f.Position = UDim2.new(0, 0, inf, 0)
        expect(f.Position, "{0, 0}, {INF, 0}", "position")
        f.Size = UDim2.new(1e20, 0, 0, 0)
        assert(f.Size.X.Scale == 100000002004087730000, "a huge scale is a float32")
        local c = Instance.new("UICorner", f)
        c.CornerRadius = UDim.new(nan, 0)
        expect(c.CornerRadius, "NAN, 0", "corner")
        local e = Instance.new("ParticleEmitter")
        e.Speed = NumberRange.new(0, inf)
        expect(e.Speed, "0 inf ", "speed")
        expect(NumberSequenceKeypoint.new(0, nan, inf), "0 nan inf ", "keypoint")
        local p = part()
        p:SetAttribute("U", UDim2.new(nan, 0, 0, 0))
        expect(p:GetAttribute("U"), "{NAN, 0}, {0, 0}", "attribute")
        p:SetAttribute("R", Rect.new(nan, 0, inf, 1))
        expect(p:GetAttribute("R"), "NAN, 0, NAN, 1", "rect attribute")
        local h = Instance.new("Humanoid")
        h:TakeDamage(nan)
        assert(h.Health ~= h.Health, tostring(h.Health))
        game:GetService("Debris"):AddItem(p, nan)
        local s = Instance.new("ScrollingFrame")
        s.CanvasPosition = Vector2.new(nan, 0)
        expect(s.CanvasPosition, "0, 0", "canvas position")
        local tw = game:GetService("TweenService"):Create(f, TweenInfo.new(0.01), {Size = UDim2.new(0, 40, nan, 0)})
        tw:Play()
    "#);
}

/// Real 0.751 client, 24 Dec 2026, probes nan2-nan6: an Attachment, a Tool's
/// Grip, a camera's Focus, a WorldPivot and a PivotOffset keep NaN as written
/// and read back the NaN it implies; PivotTo through a NaN pivot drops the
/// parts to the fallen point.
#[test]
fn attachments_grips_focus_and_pivots_keep_bad_frames() {
    run(r#"
        local p = part()
        local a = Instance.new("Attachment")
        a.Parent = p
        a.CFrame = CFrame.new(nan, 1, 2)
        expect(a.CFrame, "NAN, 1, 2, 1, 0, 0, 0, 1, 0, 0, 0, 1", "attachment cframe")
        expect(a.WorldCFrame, "NAN, NAN, NAN, 1, 0, 0, 0, 1, 0, 0, 0, 1", "attachment world cframe")
        local b = Instance.new("Attachment")
        b.Parent = p
        b.Position = Vector3.new(nan, 1, 2)
        expect(b.Position, "nan, 1, 2", "attachment position")
        local c = Instance.new("Attachment")
        c.Parent = p
        c.Orientation = Vector3.new(nan, 0, 0)
        expect(c.Orientation, "-90, nan, 0", "attachment orientation")
        expect(c.CFrame, "0, 0, 0, NAN, NAN, NAN, NAN, NAN, NAN, NAN, NAN, NAN", "attachment orientation frame")
        local d = Instance.new("Attachment")
        d.Parent = p
        d.Axis = Vector3.new(nan, 0, 0)
        expect(d.Axis, "nan, 0, 0", "attachment axis")
        expect(d.CFrame, "0, 0, 0, NAN, NAN, NAN, 0, NAN, NAN, 0, NAN, NAN", "attachment axis frame")
        local e = Instance.new("Attachment")
        e.Parent = p
        e.WorldPosition = Vector3.new(nan, 0, 0)
        expect(e.Position, "nan, nan, nan", "attachment world position, local")
        expect(e.WorldPosition, "nan, nan, nan", "attachment world position")
        -- A finite write afterwards is ordinary again.
        e.Position = Vector3.new(1, 2, 3)
        expect(e.WorldPosition, "-4299, 902, 4303", "attachment back to finite")

        local t = Instance.new("Tool")
        t.Grip = CFrame.new(nan, 0, 0)
        expect(t.Grip, "NAN, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1", "grip")
        expect(t.GripPos, "nan, 0, 0", "grip pos")

        local cam = Instance.new("Camera")
        cam.Focus = CFrame.new(nan, 0, 0)
        expect(cam.Focus, "NAN, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1", "focus")

        local q = part()
        q.PivotOffset = CFrame.new(nan, 0, 0)
        expect(q.PivotOffset, "NAN, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1", "pivot offset")
        expect(q:GetPivot(), "NAN, NAN, NAN, 1, 0, 0, 0, 1, 0, 0, 0, 1", "pivot through a bad offset")
        q:PivotTo(CFrame.new(1, 2, 3))
        expect(q.CFrame, FALLEN, "pivot to through a bad offset")

        local m = Instance.new("Model")
        local r = part()
        r.Parent = m
        m.Parent = workspace
        m.WorldPivot = CFrame.new(nan, 0, 0)
        expect(m.WorldPivot, "NAN, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1", "world pivot")
        expect(r.CFrame, BASE, "a world pivot write moves nothing")
        m:PivotTo(CFrame.new(1, 2, 3))
        expect(r.CFrame, FALLEN, "pivot to through a bad world pivot")
        expect(m.WorldPivot, "1, 2, 3, 1, 0, 0, 0, 1, 0, 0, 0, 1", "the target is the new world pivot")
        r.CFrame = base
        m:PivotTo(CFrame.new(nan, 0, 0))
        expect(r.CFrame, FALLEN, "pivot to a bad frame")
        expect(m.WorldPivot, "NAN, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1", "a bad target is kept as the world pivot")
    "#);
}
