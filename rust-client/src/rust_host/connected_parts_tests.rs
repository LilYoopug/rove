//! BasePart:GetConnectedParts as a real 0.751 client answers it (read 24 Dec
//! 2026 in Work at a Pizza Place). Every enabled rigid joint whose parts and
//! joint are in the world connects, active or not: joints between anchored
//! parts, the redundant joint of a loop, a second weld to the same part. The
//! flat list names the other part once per joint; the recursive one names
//! each part once. Ropes and hinges connect nothing.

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
        "services": {"Workspace": "ws", "ReplicatedStorage": "rs"},
        "nodes": [
            {"id": "game", "class_name": "DataModel", "name": "game", "parent": null, "properties": {}, "server_owned": true},
            {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {}, "server_owned": true},
            {"id": "rs", "class_name": "ReplicatedStorage", "name": "ReplicatedStorage", "parent": "game", "properties": {}, "server_owned": true}
        ]
    });
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    crate::rust_host::install_bindings(&lua, &world).unwrap();
    lua.load(source).exec().unwrap();
    let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

const HELPERS: &str = r#"
    local slot = 0
    local function part(name, anchored)
        local p = Instance.new("Part")
        p.Name = name
        p.Size = Vector3.new(2, 2, 2)
        p.Anchored = anchored
        p.CFrame = CFrame.new(-4300 + slot * 40 + string.byte(name) * 3, 900, 4300)
        return p
    end
    local function names(list)
        local s = {}
        for _, p in list do table.insert(s, p.Name) end
        table.sort(s)
        return table.concat(s, ",")
    end
    local function case(name, want, build)
        slot += 1
        local parts, extra = build()
        local s = {}
        for _, p in parts do
            table.insert(s, p.Name .. "[" .. names(p:GetConnectedParts(false)) .. "|"
                .. names(p:GetConnectedParts(true)) .. "|j" .. #p:GetJoints() .. "]")
        end
        local got = table.concat(s, " ")
        assert(got == want, name .. ": got " .. got .. ", want " .. want)
        for _, p in parts do p:Destroy() end
        for _, x in extra or {} do x:Destroy() end
    end
    local function wc(a, b, parent)
        local w = Instance.new("WeldConstraint")
        w.Part0, w.Part1 = a, b
        w.Parent = parent or a
        return w
    end
    local function attached(class, a, b)
        local c = Instance.new(class)
        c.Attachment0, c.Attachment1 = Instance.new("Attachment", a), Instance.new("Attachment", b)
        c.Parent = a
        return c
    end
    local function add(...)
        local parts = {...}
        for _, p in parts do p.Parent = workspace end
        return table.unpack(parts)
    end
"#;

#[test]
fn rigid_joints_connect_anchored_parts_and_loops() {
    run(&format!("{HELPERS}{}", r#"
        case("anchored weld", "A[A,B|A,B|j1] B[A,B|A,B|j1]", function()
            local A, B = add(part("A", true), part("B", true))
            wc(A, B)
            return {A, B}
        end)
        case("anchored Motor6D", "A[A,B|A,B|j1] B[A,B|A,B|j1]", function()
            local A, B = add(part("A", true), part("B", true))
            local m = Instance.new("Motor6D")
            m.Part0, m.Part1 = A, B
            m.Parent = A
            return {A, B}
        end)
        case("anchored Weld", "A[A,B|A,B|j1] B[A,B|A,B|j1]", function()
            local A, B = add(part("A", true), part("B", true))
            local w = Instance.new("Weld")
            w.Part0, w.Part1 = A, B
            w.Parent = A
            return {A, B}
        end)
        case("anchored RigidConstraint", "A[A,B|A,B|j1] B[A,B|A,B|j1]", function()
            local A, B = add(part("A", true), part("B", true))
            attached("RigidConstraint", A, B)
            return {A, B}
        end)
        case("anchored after welding", "A[A,B|A,B|j1] B[A,B|A,B|j1]", function()
            local A, B = add(part("A", false), part("B", false))
            wc(A, B)
            A.Anchored = true
            B.Anchored = true
            return {A, B}
        end)
        case("anchored ends", "A[A,B|A,B,C|j1] B[A,B,C|A,B,C|j2] C[B,C|A,B,C|j1]", function()
            local A, B, C = add(part("A", true), part("B", false), part("C", true))
            wc(A, B) wc(B, C)
            return {A, B, C}
        end)
        case("anchored loop", "A[A,B,C|A,B,C|j2] B[A,B,C|A,B,C|j2] C[A,B,C|A,B,C|j2]", function()
            local A, B, C = add(part("A", true), part("B", true), part("C", true))
            wc(A, B) wc(B, C) wc(C, A)
            return {A, B, C}
        end)
        case("free loop", "A[A,B,C|A,B,C|j2] B[A,B,C|A,B,C|j2] C[A,B,C|A,B,C|j2]", function()
            local A, B, C = add(part("A", false), part("B", false), part("C", false))
            wc(A, B) wc(B, C) wc(C, A)
            return {A, B, C}
        end)
        case("loop with a spoke", "A[A,B,C|A,B,C,D|j2] B[A,B,C|A,B,C,D|j2] C[A,B,C,D|A,B,C,D|j3] D[C,D|A,B,C,D|j1]", function()
            local A, B, C, D = add(part("A", false), part("B", false), part("C", false), part("D", true))
            wc(A, B) wc(B, C) wc(C, A) wc(C, D)
            return {A, B, C, D}
        end)
        case("two welds", "A[A,B,B|A,B|j2] B[A,A,B|A,B|j2]", function()
            local A, B = add(part("A", false), part("B", false))
            wc(A, B) wc(A, B)
            return {A, B}
        end)
        case("world model", "A[A,B|A,B|j1] B[A,B|A,B|j1]", function()
            local m = Instance.new("WorldModel")
            m.Parent = workspace
            local A, B = part("A", true), part("B", true)
            A.Parent = m B.Parent = m
            wc(A, B)
            return {A, B}, {m}
        end)
    "#));
}

#[test]
fn joints_that_do_not_act_connect_nothing() {
    run(&format!("{HELPERS}{}", r#"
        case("disabled", "A[A|A|j0] B[B|B|j0]", function()
            local A, B = add(part("A", false), part("B", false))
            wc(A, B).Enabled = false
            return {A, B}
        end)
        case("rope", "A[A|A|j1] B[B|B|j1]", function()
            local A, B = add(part("A", true), part("B", false))
            attached("RopeConstraint", A, B)
            return {A, B}
        end)
        case("hinge", "A[A|A|j1] B[B|B|j1]", function()
            local A, B = add(part("A", true), part("B", false))
            attached("HingeConstraint", A, B)
            return {A, B}
        end)
        case("parts in storage", "A[A||j0] B[B||j0]", function()
            local A, B = part("A", false), part("B", false)
            A.Parent = game:GetService("ReplicatedStorage")
            B.Parent = game:GetService("ReplicatedStorage")
            wc(A, B)
            return {A, B}
        end)
        case("one end in storage", "A[A|A|j0] B[B||j0]", function()
            local A, B = part("A", false), part("B", false)
            A.Parent = workspace
            B.Parent = game:GetService("ReplicatedStorage")
            wc(A, B)
            return {A, B}
        end)
        case("joint in storage", "A[A|A|j0] B[B|B|j0]", function()
            local A, B = add(part("A", false), part("B", false))
            local f = Instance.new("Folder")
            f.Parent = game:GetService("ReplicatedStorage")
            wc(A, B, f)
            return {A, B}, {f}
        end)
        case("self weld", "A[A|A|j0]", function()
            local A = add(part("A", false))
            wc(A, A)
            return {A}
        end)
    "#));
}

/// Real 0.751 client (24 Dec 2026): rigid joints join assemblies newest
/// first. The oldest joint of a loop is the inactive one, also when the loop
/// is closed frames later; a later weld takes a free part from one anchored
/// part to another; enabling, parenting or re-pointing a joint again doesn't
/// change its turn.
#[test]
fn the_newest_joints_hold_an_assembly_together() {
    let snapshot = json!({
        "version": 1, "sequence": 1, "services": {"Workspace": "ws"},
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
    lua.load(r#"
        local slot = 0
        local function part(name, anchored)
            local p = Instance.new("Part")
            p.Name = name
            p.Size = Vector3.new(2, 2, 2)
            p.Anchored = anchored
            p.CFrame = CFrame.new(-4300 + slot * 40 + string.byte(name) * 3, 900, 4300)
            p.Parent = workspace
            return p
        end
        local function wc(name, a, b, parent)
            local w = Instance.new("WeldConstraint")
            w.Name = name
            w.Part0, w.Part1 = a, b
            if parent ~= false then w.Parent = parent or a end
            return w
        end
        local function state(joints, parts)
            local s = {}
            for _, j in joints do table.insert(s, j.Name .. "=" .. (j.Active and "1" or "0")) end
            local r = {}
            for _, p in parts do table.insert(r, p.Name .. ">" .. p.AssemblyRootPart.Name) end
            return table.concat(s, ",") .. " " .. table.concat(r, ",")
        end
        local function check(name, got, want)
            assert(got == want, name .. ": got " .. got .. ", want " .. want)
        end
        cases = {}
        function cases.loop()
            slot += 1
            local A, B, C = part("A", false), part("B", false), part("C", false)
            local w1, w2, w3 = wc("w1", A, B), wc("w2", B, C), wc("w3", C, A)
            check("same frame", state({w1, w2, w3}, {A, B, C}), "w1=0,w2=1,w3=1 A>C,B>C,C>C")
            w3.Enabled = false
            check("newest off", state({w1, w2, w3}, {A, B, C}), "w1=1,w2=1,w3=0 A>C,B>C,C>C")
            w3.Enabled = true
            check("newest on", state({w1, w2, w3}, {A, B, C}), "w1=0,w2=1,w3=1 A>C,B>C,C>C")
            w1.Parent = B
            w1.Part1 = nil
            w1.Part1 = B
            check("oldest moved", state({w1, w2, w3}, {A, B, C}), "w1=0,w2=1,w3=1 A>C,B>C,C>C")
        end
        function cases.parented_backwards()
            slot += 1
            local A, B, C = part("A", false), part("B", false), part("C", false)
            local w1, w2, w3 = wc("w1", A, B, false), wc("w2", B, C, false), wc("w3", C, A, false)
            w3.Parent = C w2.Parent = B w1.Parent = A
            check("parent order", state({w1, w2, w3}, {A, B, C}), "w1=0,w2=1,w3=1 A>C,B>C,C>C")
        end
        function cases.anchored_ends()
            slot += 1
            local A, B, C = part("A", true), part("B", false), part("C", true)
            local bc, ab = wc("bc", B, C), wc("ab", A, B)
            check("newest to A", state({bc, ab}, {A, B, C}), "bc=0,ab=1 A>A,B>A,C>C")
        end
        function cases.later()
            slot += 1
            local A, B, C = part("A", false), part("B", false), part("C", false)
            later = {A = A, B = B, C = C, w1 = wc("w1", A, B), w2 = wc("w2", B, C)}
            check("open", state({later.w1, later.w2}, {A, B, C}), "w1=1,w2=1 A>C,B>C,C>C")
            slot += 1
            local P, Q, R = part("P", true), part("Q", false), part("R", true)
            later.P, later.Q, later.R = P, Q, R
            later.pq = wc("pq", P, Q)
        end
        function cases.closed()
            local l = later
            l.w3 = wc("w3", l.C, l.A)
            check("closed later", state({l.w1, l.w2, l.w3}, {l.A, l.B, l.C}), "w1=0,w2=1,w3=1 A>C,B>C,C>C")
            l.qr = wc("qr", l.Q, l.R)
            check("moved to R", state({l.pq, l.qr}, {l.P, l.Q, l.R}), "pq=0,qr=1 P>P,Q>R,R>R")
        end
    "#).exec().unwrap();
    let step = |name: &str| {
        lua.load(format!("cases.{name}()")).exec().unwrap();
        let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    };
    for name in ["loop", "parented_backwards", "anchored_ends", "later", "closed"] {
        step(name);
    }
}

/// Real 0.751 client (24 Dec 2026): joint classes take turns. Welds,
/// ManualWelds, Snaps, Glues and ManualGlues join first, then
/// RigidConstraints, WeldConstraints, Motors, Motor6Ds and kinematic
/// AnimationConstraints; a loop's lowest joint is the inactive one whatever
/// its age.
#[test]
fn joint_classes_take_turns_before_age() {
    run(&format!("{HELPERS}{}", r#"
        local function join(class, a, b)
            local j = Instance.new(class)
            if class == "RigidConstraint" or class == "AnimationConstraint" then
                local mid = a.CFrame:Lerp(b.CFrame, 0.5)
                local a0 = Instance.new("Attachment") a0.CFrame = a.CFrame:Inverse() * mid a0.Parent = a
                local a1 = Instance.new("Attachment") a1.CFrame = b.CFrame:Inverse() * mid a1.Parent = b
                j.Attachment0, j.Attachment1 = a0, a1
                if class == "AnimationConstraint" then j.IsKinematic = true end
            else
                j.Part0, j.Part1 = a, b
                if class ~= "WeldConstraint" then j.C0 = a.CFrame:Inverse() * b.CFrame end
            end
            j.Parent = a
            return j
        end
        local function loop(classes, want)
            slot += 1
            local A, B, C = add(part("A", false), part("B", false), part("C", false))
            local js = {join(classes[1], A, B), join(classes[2], B, C), join(classes[3], C, A)}
            local s = {}
            for _, j in js do table.insert(s, j.Active and "1" or "0") end
            local got = table.concat(s)
            assert(got == want, table.concat(classes, ">") .. ": got " .. got .. ", want " .. want)
            A:Destroy() B:Destroy() C:Destroy()
        end
        local W = "WeldConstraint"
        for _, higher in {"Weld", "ManualWeld", "Snap", "Glue", "ManualGlue", "RigidConstraint"} do
            loop({higher, W, W}, "101")
            loop({W, W, higher}, "011")
        end
        for _, lower in {"Motor", "Motor6D", "AnimationConstraint"} do
            loop({lower, W, W}, "011")
            loop({W, W, lower}, "110")
        end
        loop({"Motor", "Motor6D", "Motor6D"}, "101")
        loop({"Motor6D", "Motor6D", "Motor"}, "011")
        loop({"Motor6D", "Motor6D", "Motor6D"}, "011")
        loop({"AnimationConstraint", "Motor6D", "Motor6D"}, "011")
        loop({"Motor6D", "Motor6D", "AnimationConstraint"}, "110")
        for _, same in {"ManualWeld", "Snap", "Glue", "ManualGlue"} do
            loop({same, "Weld", "Weld"}, "011")
            loop({"Weld", "Weld", same}, "011")
        end
        loop({"RigidConstraint", "Weld", "Weld"}, "011")
        loop({"Weld", "Weld", "RigidConstraint"}, "110")
        loop({"Snap", "RigidConstraint", "RigidConstraint"}, "101")
        loop({"Motor", "AnimationConstraint", "AnimationConstraint"}, "101")
        loop({"Weld", "Motor6D", W}, "101")
        loop({W, "Weld", "Motor6D"}, "110")
        loop({"Motor6D", W, "Weld"}, "011")
    "#));
}
