//! Model.PrimaryPart once its part leaves the model, as a real 0.751 client
//! answers (Crossroads, 29 Dec 2026, probes ap1, pp2, pp3 and pp4; their
//! outputs are in relcheck/engine-sweep/new/oracle/*-real.txt). Each
//! expected row below is the real client's row for the same steps.

use super::scheduler;
use super::world::World;
use mlua::Lua;
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

const HELPERS: &str = r#"
    lines = {}
    function rec(name, f)
        local ok, a = pcall(f)
        lines[#lines + 1] = name .. " | ok=" .. tostring(ok) .. " | " .. tostring(a)
    end
    function mk(outside)
        local m = Instance.new("Model")
        local pa = Instance.new("Part") pa.Anchored = true pa.Name = "A" pa.Position = Vector3.new(0, 500, 0) pa.Parent = m
        local pb = Instance.new("Part") pb.Anchored = true pb.Name = "B" pb.Position = Vector3.new(4, 500, 0) pb.Parent = m
        local o = Instance.new("Part") o.Anchored = true o.Name = "O" o.Position = Vector3.new(100, 500, 0) o.Parent = workspace
        m.Parent = workspace
        if outside ~= nil then m.PrimaryPart = outside and o or pa end
        return m, pa, pb, o
    end
    function pp(m) return tostring(m.PrimaryPart) end
    function P(x) return tostring(x.Position) end
    function pv(m) return P(m:GetPivot()) .. " wp " .. P(m.WorldPivot) end
"#;

/// Runs `source`, steps the scheduler once, then runs `after` (if any);
/// returns the rows both recorded.
fn rows(source: &str, after: Option<&str>) -> Vec<String> {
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
    if let Some(after) = after {
        lua.load(after).exec().unwrap();
    }
    let lines: mlua::Table = lua.globals().get("lines").unwrap();
    lines.sequence_values::<String>().map(Result::unwrap).collect()
}

fn check(source: &str, after: Option<&str>, expected: &[&str]) {
    let got = rows(source, after);
    assert_eq!(got, expected, "\n got: {got:#?}");
}

const NO_PRIMARY: &str = "Model:SetPrimaryPartCFrame() failed because no PrimaryPart has been set, or the PrimaryPart no longer exists. Please set Model.PrimaryPart before using this.";

#[test]
fn primary_part_reparented_out_reads_nil_and_pivots_from_its_last_pivot() {
    // ap1, then pp2 c1.
    let fail = format!("SetPrimaryPartCFrame after A moved out | ok=false | {NO_PRIMARY}");
    check(
        r#"
        local m, pa, pb, o = mk(false)
        rec("PP set", function() return pp(m) end)
        pa.Parent = workspace
        rec("PP after A moved out", function() return pp(m) end)
        rec("PivotTo after A moved out", function() m:PivotTo(CFrame.new(0, 600, 0)) return P(pb) .. " pivot " .. P(m:GetPivot()) end)
        rec("SetPrimaryPartCFrame after A moved out", function() m:SetPrimaryPartCFrame(CFrame.new(0, 650, 0)) return P(pb) end)
        rec("PP = outside part", function() m.PrimaryPart = pa return pp(m) end)
        pa.Parent = m
        rec("PP after A back", function() return pp(m) end)
        m.PrimaryPart = pa
        pa:Destroy()
        rec("PP after A destroyed", function() return pp(m) end)
        rec("PivotTo after A destroyed", function() m:PivotTo(CFrame.new(0, 700, 0)) return P(pb) end)
        local m, pa = mk(false)
        pa.Position = Vector3.new(0, 510, 0)
        pa.Parent = workspace
        rec("c1 after out", function() return pp(m) .. " " .. pv(m) end)
        pa.Parent = m
        rec("c1 after back", function() return pp(m) .. " " .. pv(m) end)
        "#,
        None,
        &[
            "PP set | ok=true | A",
            "PP after A moved out | ok=true | nil",
            "PivotTo after A moved out | ok=true | 4, 600, 0 pivot 0, 600, 0",
            &fail,
            "PP = outside part | ok=true | A",
            "PP after A back | ok=true | A",
            "PP after A destroyed | ok=true | nil",
            "PivotTo after A destroyed | ok=true | 4, 800, 0",
            "c1 after out | ok=true | nil 0, 510, 0 wp 0, 510, 0",
            "c1 after back | ok=true | nil 0, 510, 0 wp 0, 510, 0",
        ],
    );
}

#[test]
fn primary_part_leaving_keeps_its_pivot_offset_and_replaces_a_set_pivot() {
    // pp2 c2, pp4 f10, pp3 e1/e2, pp4 f5.
    check(
        r#"
        local m, pa = mk(nil)
        pa.PivotOffset = CFrame.new(1, 2, 3)
        m.PrimaryPart = pa
        pa.Parent = nil
        rec("c2 after Parent=nil", function() return pp(m) .. " " .. pv(m) end)
        pa.Parent = m
        rec("c2 after back", function() return pp(m) end)
        local m, pa = mk(nil)
        pa.PivotOffset = CFrame.new(0, 0, 5)
        m.PrimaryPart = pa
        m.WorldPivot = CFrame.new(7, 7, 7)
        pa.Parent = workspace
        rec("f10 after out", function() return P(m.WorldPivot) end)
        local m, pa = mk(false)
        pa.Parent = workspace pa.Parent = m
        rec("e1 out and back, no read", function() return pp(m) end)
        m.PrimaryPart = pa
        pa.Parent = nil
        pa.Position = Vector3.new(0, 900, 0)
        rec("e2 out then moved", function() return pp(m) .. " wp " .. P(m.WorldPivot) end)
        local m, pa = mk(false)
        local f = Instance.new("Folder") f.Parent = m
        pa.Parent = f
        pa.Position = Vector3.new(0, 520, 0)
        f:Destroy()
        rec("f5 folder destroyed", function() return pp(m) .. " " .. P(m:GetPivot()) end)
        "#,
        None,
        &[
            "c2 after Parent=nil | ok=true | nil 1, 502, 3 wp 1, 502, 3",
            "c2 after back | ok=true | nil",
            "f10 after out | ok=true | 0, 500, 5",
            "e1 out and back, no read | ok=true | nil",
            "e2 out then moved | ok=true | nil wp 0, 500, 0",
            "f5 folder destroyed | ok=true | nil 0, 520, 0",
        ],
    );
}

#[test]
fn primary_part_moves_inside_the_model_keep_it() {
    // pp2 c4 and c5, pp4 f6 and f7.
    check(
        r#"
        local m, pa = mk(nil)
        local f = Instance.new("Folder") f.Parent = m
        local g = Instance.new("Folder") g.Parent = m
        pa.Parent = f
        m.PrimaryPart = pa
        pa.Parent = g
        rec("c4 moved within model", function() return pp(m) end)
        g.Parent = workspace
        rec("c4 folder out", function() return pp(m) end)
        local m = mk(false)
        m.Parent = nil
        rec("c5 model Parent=nil", function() return pp(m) end)
        m.Parent = workspace
        rec("c5 model back", function() return pp(m) end)
        local m, pa = mk(false)
        local n = Instance.new("Model") n.Parent = m
        pa.Parent = n
        rec("f6 into sub-model", function() return pp(m) end)
        n.PrimaryPart = pa
        pa.Parent = m
        rec("f7 out of sub-model, still in M", function() return "M " .. pp(m) .. " N " .. pp(n) end)
        "#,
        None,
        &[
            "c4 moved within model | ok=true | A",
            "c4 folder out | ok=true | nil",
            "c5 model Parent=nil | ok=true | A",
            "c5 model back | ok=true | A",
            "f6 into sub-model | ok=true | A",
            "f7 out of sub-model, still in M | ok=true | M A N nil",
        ],
    );
}

#[test]
fn primary_part_outside_the_model_is_used_until_world_pivot_is_read() {
    // pp3 d1-d11, pp4 f1, f2, f4 and f11.
    check(
        r#"
        local m, pa, pb, o = mk(true)
        rec("d1 read", function() return pp(m) end)
        rec("d1 GetPivot", function() return P(m:GetPivot()) end)
        rec("d1 after GetPivot", function() return pp(m) .. " wp " .. P(m.WorldPivot) end)
        rec("d1 after WorldPivot read", function() return pp(m) end)
        local m, pa, pb, o = mk(true)
        rec("d2 GetPrimaryPartCFrame", function() return P(m:GetPrimaryPartCFrame()) end)
        rec("d2 after", function() return pp(m) end)
        local m, pa, pb, o = mk(true)
        rec("d3 PivotTo", function() m:PivotTo(CFrame.new(0, 600, 0)) return P(o) .. " B " .. P(pb) end)
        rec("d3 after", function() return pp(m) .. " " .. P(m:GetPivot()) end)
        local m, pa, pb, o = mk(true)
        local f = Instance.new("Folder") f.Parent = workspace
        o.Parent = f
        rec("d4 moved elsewhere outside", function() return pp(m) end)
        o.Parent = m
        rec("d4 then in", function() return pp(m) end)
        o.Parent = workspace
        rec("d4 then out", function() return pp(m) .. " wp " .. P(m.WorldPivot) end)
        local m, pa, pb, o = mk(true)
        rec("d7 MoveTo", function() m:MoveTo(Vector3.new(0, 700, 0)) return P(o) .. " B " .. P(pb) end)
        rec("d7 after", function() return pp(m) end)
        local m, pa, pb, o = mk(true)
        -- Its CFrame reads -96, 500, 0 on the real client (not matched here).
        rec("d8 GetBoundingBox", function() local _, size = m:GetBoundingBox() return "size " .. tostring(size) end)
        rec("d8 after", function() return pp(m) end)
        local m, pa, pb, o = mk(true)
        rec("f11 GetExtentsSize outside", function() return tostring(m:GetExtentsSize()) end)
        rec("f11 after", function() return pp(m) end)
        local m, pa, pb, o = mk(true)
        rec("d10 TranslateBy", function() m:TranslateBy(Vector3.new(0, 10, 0)) return P(o) .. " B " .. P(pb) end)
        rec("d10 after", function() return pp(m) end)
        local m, pa, pb, o = mk(true)
        rec("d11 ScaleTo", function() m:ScaleTo(2) return P(o) .. " B " .. P(pb) end)
        rec("d11 after", function() return pp(m) end)
        local m, pa, pb, o = mk(true)
        rec("f1 SetPrimaryPartCFrame outside", function() m:SetPrimaryPartCFrame(CFrame.new(100, 600, 0)) return "O " .. P(o) .. " A " .. P(pa) .. " B " .. P(pb) end)
        rec("f1 after", function() return pp(m) .. " " .. P(m:GetPivot()) end)
        local m, pa, pb, o = mk(true)
        o:Destroy()
        rec("f2 outside destroyed GetPivot", function() return pp(m) .. " " .. P(m:GetPivot()) end)
        rec("f2 PivotTo", function() m:PivotTo(CFrame.new(0, 700, 0)) return "A " .. P(pa) .. " B " .. P(pb) end)
        rec("f2 after", function() return pp(m) end)
        "#,
        None,
        &[
            "d1 read | ok=true | O",
            "d1 GetPivot | ok=true | 100, 500, 0",
            "d1 after GetPivot | ok=true | O wp 2, 500, 0",
            "d1 after WorldPivot read | ok=true | nil",
            "d2 GetPrimaryPartCFrame | ok=true | 100, 500, 0",
            "d2 after | ok=true | O",
            "d3 PivotTo | ok=true | 100, 500, 0 B -96, 600, 0",
            "d3 after | ok=true | O 100, 500, 0",
            "d4 moved elsewhere outside | ok=true | O",
            "d4 then in | ok=true | O",
            "d4 then out | ok=true | nil wp 100, 500, 0",
            "d7 MoveTo | ok=true | 100, 500, 0 B -96, 700, 0",
            "d7 after | ok=true | O",
            "d8 GetBoundingBox | ok=true | size 8, 1.2000000476837158, 2",
            "d8 after | ok=true | nil",
            "f11 GetExtentsSize outside | ok=true | 8, 1.2000000476837158, 2",
            "f11 after | ok=true | nil",
            "d10 TranslateBy | ok=true | 100, 500, 0 B 4, 510, 0",
            "d10 after | ok=true | O",
            "d11 ScaleTo | ok=true | 100, 500, 0 B -92, 500, 0",
            "d11 after | ok=true | O",
            "f1 SetPrimaryPartCFrame outside | ok=true | O 100, 600, 0 A 0, 600, 0 B 4, 600, 0",
            "f1 after | ok=true | O 100, 600, 0",
            "f2 outside destroyed GetPivot | ok=true | O 100, 500, 0",
            "f2 PivotTo | ok=true | A -100, 700, 0 B -96, 700, 0",
            "f2 after | ok=true | O",
        ],
    );
}

#[test]
fn primary_part_cleared_by_leaving_fires_changed_but_a_world_pivot_read_does_not() {
    // pp4 f8 and f9: the removal fires the PrimaryPart and WorldPivot
    // signals (deferred, after the frame); the WorldPivot read drops it
    // silently.
    check(
        r#"
        local m, pa = mk(false)
        fired, wfired = false, false
        m:GetPropertyChangedSignal("PrimaryPart"):Connect(function() fired = true end)
        m:GetPropertyChangedSignal("WorldPivot"):Connect(function() wfired = true end)
        pa.Parent = workspace
        local m2 = mk(true)
        fired2 = false
        m2:GetPropertyChangedSignal("PrimaryPart"):Connect(function() fired2 = true end)
        local _ = m2.WorldPivot
        "#,
        Some(r#"
        rec("f8 Changed fired after frame", function() return tostring(fired) .. " wp " .. tostring(wfired) end)
        rec("f9 WorldPivot-read clear fires Changed", function() return tostring(fired2) end)
        "#),
        &[
            "f8 Changed fired after frame | ok=true | true wp true",
            "f9 WorldPivot-read clear fires Changed | ok=true | false",
        ],
    );
}

const ORDER: &str = r#"
    function watch(order, tag, sig)
        sig:Connect(function(k) order[#order + 1] = k ~= nil and type(k) == "string" and tag .. ":" .. k or tag end)
    end
    function std(order, m, pa)
        watch(order, "DR", m.DescendantRemoving)
        watch(order, "PP", m:GetPropertyChangedSignal("PrimaryPart"))
        watch(order, "WP", m:GetPropertyChangedSignal("WorldPivot"))
        watch(order, "CR", m.ChildRemoved)
        watch(order, "AC", pa.AncestryChanged)
        watch(order, "PA", pa:GetPropertyChangedSignal("Parent"))
        watch(order, "MC", m.Changed)
    end
"#;

#[test]
fn primary_part_clear_fires_world_pivot_then_primary_part_before_child_removed_and_no_changed() {
    // pv2 h1, h2, h3, h6 and pv3 i1, i3, i4 (real client): the clear comes
    // after DescendantRemoving (and Destroying) and before ChildRemoved;
    // WorldPivot's signal fires even when the pivot was already there; no
    // Changed fires for the clear, nor for a script's WorldPivot write.
    check(
        &format!(r#"{ORDER}
        local m1, a1 = mk(false) o1 = {{}} std(o1, m1, a1)
        a1.Parent = workspace
        local m2, a2 = mk(false) o2 = {{}} std(o2, m2, a2) watch(o2, "DS", a2.Destroying)
        a2:Destroy()
        local m3, a3 = mk(false)
        local f = Instance.new("Folder") f.Parent = m3 a3.Parent = f
        o3 = {{}}
        watch(o3, "DR", m3.DescendantRemoving)
        watch(o3, "PP", m3:GetPropertyChangedSignal("PrimaryPart"))
        watch(o3, "WP", m3:GetPropertyChangedSignal("WorldPivot"))
        watch(o3, "CR", m3.ChildRemoved)
        watch(o3, "MC", m3.Changed)
        f.Parent = workspace
        local m6, a6 = mk(false)
        m6.WorldPivot = a6:GetPivot()
        o6 = {{}}
        watch(o6, "WP", m6:GetPropertyChangedSignal("WorldPivot"))
        watch(o6, "PP", m6:GetPropertyChangedSignal("PrimaryPart"))
        a6.Parent = workspace
        local m4 = mk(false) o4 = {{}}
        watch(o4, "MC", m4.Changed)
        m4.WorldPivot = CFrame.new(1, 2, 3)
        m4.PrimaryPart = nil
        "#),
        Some(r#"
        rec("h1 reparent order", function() return table.concat(o1, ",") end)
        rec("h2 destroy order", function() return table.concat(o2, ",") end)
        rec("h3 folder out order", function() return table.concat(o3, ",") end)
        rec("h6 WorldPivot already there", function() return table.concat(o6, ",") end)
        rec("i2 i4 script writes", function() return table.concat(o4, ",") end)
        "#),
        &[
            "h1 reparent order | ok=true | DR,WP,PP,CR,AC,PA",
            "h2 destroy order | ok=true | DS,DR,WP,PP,CR,AC,PA",
            // DescendantRemoving fires for the folder and for A; the real
            // probe's Wait saw the first only.
            "h3 folder out order | ok=true | DR,DR,WP,PP,CR",
            "h6 WorldPivot already there | ok=true | WP,PP",
            "i2 i4 script writes | ok=true | MC:PrimaryPart",
        ],
    );
}

#[test]
fn primary_part_clears_through_nested_models_clear_all_children_and_moves_between_models() {
    // pv1 g1, g2, g4, g7, g9, g12, g13 and pv2 h4 (real client rows).
    check(
        r#"
        local function part(name, x, parent)
            local p = Instance.new("Part") p.Anchored = true p.Name = name p.Position = Vector3.new(x, 500, 0) p.Parent = parent
            return p
        end
        do local o = Instance.new("Model") local n = Instance.new("Model") n.Parent = o
            local a = part("A", 10, n) part("B", 14, o)
            o.Parent = workspace o.PrimaryPart = a n.PrimaryPart = a
            n.Parent = workspace
            rec("g1 inner model moved out", function() return "O " .. pp(o) .. " N " .. pp(n) .. " Opivot " .. P(o:GetPivot()) end) end
        do local m, pa = mk(false) m.Parent = nil pa.Parent = workspace
            rec("g2 model in nil, part out", function() return pp(m) .. " " .. P(m:GetPivot()) end) end
        do local m, pa = mk(false) pa.PivotOffset = CFrame.new(0, 0, 3) m:ClearAllChildren()
            rec("g4 ClearAllChildren", function() return pp(m) .. " " .. P(m:GetPivot()) end) end
        do local o = Instance.new("Model") local n = Instance.new("Model") n.Parent = o
            local a = part("A", 10, n) part("B", 14, o)
            o.Parent = workspace o.PrimaryPart = a
            n:Destroy()
            rec("g7 inner model destroyed", function() return pp(o) .. " " .. P(o:GetPivot()) .. " wp " .. P(o.WorldPivot) end) end
        do local m, pa, pb, o = mk(true) o.Parent = m
            rec("g9 outside moved in", function() return pp(m) end)
            o.Parent = workspace
            rec("g9 moved back out", function() return pp(m) .. " wp " .. P(m.WorldPivot) end) end
        do local m, pa = mk(false) local k = Instance.new("Model") k.Parent = workspace pa.Parent = k
            rec("g12 to another model", function() return "M " .. pp(m) .. " K " .. pp(k) end) end
        do local m, pa = mk(false)
            local f1 = Instance.new("Folder") f1.Parent = m local f2 = Instance.new("Folder") f2.Parent = m
            pa.Parent = f1 f1.Parent = f2
            rec("g13 folder within model", function() return pp(m) end) end
        do local m, pa = mk(false) local f = Instance.new("Folder") f.Parent = m pa.Parent = f
            pcall(function() f.Parent = pa end)
            rec("h4 after a circular write", function() return pp(m) end) end
        "#,
        None,
        &[
            "g1 inner model moved out | ok=true | O nil N A Opivot 10, 500, 0",
            "g2 model in nil, part out | ok=true | nil 0, 500, 0",
            "g4 ClearAllChildren | ok=true | nil 0, 500, 3",
            "g7 inner model destroyed | ok=true | nil 10, 500, 0 wp 10, 500, 0",
            "g9 outside moved in | ok=true | O",
            "g9 moved back out | ok=true | nil wp 100, 500, 0",
            "g12 to another model | ok=true | M nil K nil",
            "g13 folder within model | ok=true | A",
            "h4 after a circular write | ok=true | A",
        ],
    );
}

#[test]
fn world_pivot_moves_fire_its_signal_and_no_changed() {
    // pv4 j1-j5 (real client): PivotTo, MoveTo and a WorldPivot write fire
    // the WorldPivot signal and no Model.Changed, with or without a
    // PrimaryPart.
    check(
        r#"
        seen = {}
        local function probe(name, primary, act)
            local m = mk(nil)
            if primary then m.PrimaryPart = m.A end
            local row = {mc = "none", wp = false}
            seen[#seen + 1] = {name, row}
            m.Changed:Connect(function(k) if row.mc == "none" then row.mc = k end end)
            m:GetPropertyChangedSignal("WorldPivot"):Connect(function() row.wp = true end)
            act(m)
        end
        probe("j1 PivotTo with PP", true, function(m) m:PivotTo(CFrame.new(0, 600, 0)) end)
        probe("j2 PivotTo no PP", false, function(m) m:PivotTo(CFrame.new(0, 600, 0)) end)
        probe("j3 WorldPivot write with PP", true, function(m) m.WorldPivot = CFrame.new(1, 2, 3) end)
        probe("j4 WorldPivot write no PP", false, function(m) m.WorldPivot = CFrame.new(1, 2, 3) end)
        probe("j5 MoveTo no PP", false, function(m) m:MoveTo(Vector3.new(0, 700, 0)) end)
        "#,
        Some(r#"
        for _, s in ipairs(seen) do
            rec(s[1], function() return "Changed " .. s[2].mc .. " wpsignal " .. tostring(s[2].wp) end)
        end
        "#),
        &[
            "j1 PivotTo with PP | ok=true | Changed none wpsignal true",
            "j2 PivotTo no PP | ok=true | Changed none wpsignal true",
            "j3 WorldPivot write with PP | ok=true | Changed none wpsignal true",
            "j4 WorldPivot write no PP | ok=true | Changed none wpsignal true",
            "j5 MoveTo no PP | ok=true | Changed none wpsignal true",
        ],
    );
}
