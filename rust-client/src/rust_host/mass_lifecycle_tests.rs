//! Part mass and assembly centers as a real 0.751 client reports them (read
//! 23 Dec 2026 in Work at a Pizza Place). A destroyed part keeps its own mass
//! and center and is no longer in an assembly. An anchored part is its
//! assembly's root: the assembly's center is still mass-weighted, and the
//! root keeps its mass even when Massless.

use super::scheduler;
use super::world::World;
use mlua::Lua;
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

fn client() -> (Lua, Rc<RefCell<scheduler::Scheduler>>) {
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
    (lua, sched)
}

fn run(source: &str) {
    let (lua, sched) = client();
    lua.load(source).exec().unwrap();
    let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

const HELPERS: &str = r#"
    local function members(p)
        local function n(v) return string.format("%.4f", v) end
        local root = p.AssemblyRootPart
        return string.format("Mass:%s AssemblyMass:%s GetMass:%s COM:%s Root:%s",
            n(p.Mass), n(p.AssemblyMass), n(p:GetMass()), tostring(p.AssemblyCenterOfMass),
            root and root.Name or "nil")
    end
    local function check(name, got, want)
        assert(got == want, name .. ": got " .. got .. ", want " .. want)
    end
    local base = CFrame.new(-4300, 600, 4300)
"#;

#[test]
fn a_destroyed_part_keeps_its_mass_and_leaves_its_assembly() {
    run(&format!("{HELPERS}{}", r#"
        local p = Instance.new("Part")
        p.Size = Vector3.new(2, 3, 4)
        p.CFrame = base
        check("unparented", members(p), "Mass:16.8000 AssemblyMass:16.8000 GetMass:16.8000 COM:-4300, 600, 4300 Root:nil")
        p.Anchored = true
        p.Parent = workspace
        check("live", members(p), "Mass:16.8000 AssemblyMass:inf GetMass:16.8000 COM:-4300, 600, 4300 Root:Part")
        p:Destroy()
        check("destroyed", members(p), "Mass:16.8000 AssemblyMass:16.8000 GetMass:16.8000 COM:-4300, 600, 4300 Root:nil")

        local a = Instance.new("Part")
        a.Name = "A"
        a.Size = Vector3.new(2, 3, 4)
        a.Anchored = true
        a.CFrame = base
        local b = Instance.new("Part")
        b.Name = "B"
        b.Size = Vector3.new(1, 1, 1)
        b.CFrame = base * CFrame.new(0, 2, 0)
        local w = Instance.new("WeldConstraint")
        w.Part0, w.Part1 = a, b
        w.Parent = a
        b.Parent = a
        a.Parent = workspace
        local com = b.AssemblyCenterOfMass
        assert(math.abs(com.Y - 600.08) < 1e-3 and com.X == -4300 and com.Z == 4300, tostring(com))
        check("welded", string.format("%.4f %s %s", b.Mass, tostring(b.AssemblyMass), b.AssemblyRootPart.Name), "0.7000 inf A")
        a:Destroy()
        check("welded destroyed", members(b), "Mass:0.7000 AssemblyMass:0.7000 GetMass:0.7000 COM:-4300, 602, 4300 Root:nil")

        local r = Instance.new("Part")
        r.Size = Vector3.new(2, 3, 4)
        r.Anchored = true
        r.CFrame = base
        r.Parent = workspace
        r.Parent = nil
        check("removed", members(r), "Mass:16.8000 AssemblyMass:16.8000 GetMass:16.8000 COM:-4300, 600, 4300 Root:nil")
    "#));
}

#[test]
fn an_anchored_root_keeps_its_mass_in_the_assembly_center() {
    run(&format!("{HELPERS}{}", r#"
        local function f(v) return string.format("%.4f,%.4f,%.4f", v.X, v.Y, v.Z) end
        local function pair(pa, qa, pm, qm, parent)
            local p = Instance.new("Part")
            p.Name = "P"
            p.Size = Vector3.new(2, 2, 2)
            p.CFrame = base
            p.Anchored, p.Massless = pa, pm
            local q = Instance.new("Part")
            q.Name = "Q"
            q.Size = Vector3.new(2, 2, 2)
            q.CFrame = base * CFrame.new(4, 0, 0)
            q.Anchored, q.Massless = qa, qm
            local w = Instance.new("WeldConstraint")
            w.Part0, w.Part1 = p, q
            w.Parent = p
            q.Parent = p
            p.Parent = parent
            local root = p.AssemblyRootPart
            local s = "Pc=" .. f(p.AssemblyCenterOfMass) .. " Qc=" .. f(q.AssemblyCenterOfMass)
                .. " Pm=" .. tostring(p.AssemblyMass) .. " root=" .. (root and root.Name or "nil")
            p:Destroy()
            return s
        end
        local rs = game:GetService("ReplicatedStorage")
        check("qAnch", pair(false, true, false, false, workspace),
            "Pc=-4298.0000,600.0000,4300.0000 Qc=-4298.0000,600.0000,4300.0000 Pm=inf root=Q")
        check("qAnchMassless", pair(false, true, false, true, workspace),
            "Pc=-4298.0000,600.0000,4300.0000 Qc=-4298.0000,600.0000,4300.0000 Pm=inf root=Q")
        check("pMasslessQAnch", pair(false, true, true, false, workspace),
            "Pc=-4296.0000,600.0000,4300.0000 Qc=-4296.0000,600.0000,4300.0000 Pm=inf root=Q")
        check("bothAnchPMassless", pair(true, true, true, false, workspace),
            "Pc=-4300.0000,600.0000,4300.0000 Qc=-4296.0000,600.0000,4300.0000 Pm=inf root=P")
        check("bothAnch", pair(true, true, false, false, workspace),
            "Pc=-4300.0000,600.0000,4300.0000 Qc=-4296.0000,600.0000,4300.0000 Pm=inf root=P")
        check("qMassless", pair(false, false, false, true, workspace),
            "Pc=-4300.0000,600.0000,4300.0000 Qc=-4300.0000,600.0000,4300.0000 Pm=5.599999904632568 root=P")
        check("stored qAnchMassless", pair(false, true, false, true, rs),
            "Pc=-4300.0000,600.0000,4300.0000 Qc=-4296.0000,600.0000,4300.0000 Pm=5.599999904632568 root=nil")
        check("stored qAnch", pair(false, true, false, false, rs),
            "Pc=-4300.0000,600.0000,4300.0000 Qc=-4296.0000,600.0000,4300.0000 Pm=5.599999904632568 root=nil")
    "#));
}

/// Real 0.751 client: an anchored 2-stud cube moving at (3, 4, 0) and spinning
/// at 2 rad/s, then welded to a free cube 6 studs out, keeps its rigid motion:
/// the center (3 studs out) reads (3, 10, 0). Motion set after the weld is the
/// center's own. Releasing the anchor changes neither.
#[test]
fn an_anchored_assembly_moves_about_its_weighted_center() {
    run(&format!("{HELPERS}{}", r#"
        local function f(v) return string.format("%.3f,%.3f,%.3f", v.X, v.Y, v.Z) end
        local function make(x)
            local b = CFrame.new(-4300 + x, 600, 4300)
            local pin = Instance.new("Part")
            pin.Name = "Pin"
            pin.Size = Vector3.new(2, 2, 2)
            pin.Anchored = true
            pin.CFrame = b
            local q = Instance.new("Part")
            q.Name = "Q"
            q.Size = Vector3.new(2, 2, 2)
            q.CFrame = b * CFrame.new(6, 0, 0)
            q.RootPriority = 100
            return pin, q
        end
        local function weld(pin, q)
            local w = Instance.new("WeldConstraint")
            w.Part0, w.Part1 = pin, q
            w.Parent = pin
        end
        local function snap(pin, q)
            return table.concat({pin.AssemblyRootPart.Name, f(pin.AssemblyCenterOfMass),
                f(pin.AssemblyLinearVelocity), f(q.AssemblyLinearVelocity),
                f(pin:GetVelocityAtPosition(q.Position)), f(pin:GetVelocityAtPosition(pin.Position)),
                f(pin.Velocity), f(q.Velocity)}, " ")
        end
        local spin, speed = Vector3.new(0, 0, 2), Vector3.new(3, 4, 0)

        local pin, q = make(0)
        pin.Parent = workspace
        pin.AssemblyLinearVelocity, pin.AssemblyAngularVelocity = speed, spin
        q.Parent = workspace
        weld(pin, q)
        local before = "-4297.000,600.000,4300.000 3.000,10.000,0.000 3.000,10.000,0.000 3.000,16.000,0.000 3.000,4.000,0.000 3.000,4.000,0.000 3.000,16.000,0.000"
        check("set then welded", snap(pin, q), "Pin " .. before)
        pin.Anchored = false
        check("set then welded, released", snap(pin, q), "Q " .. before)

        pin, q = make(40)
        pin.Parent = workspace
        q.Parent = workspace
        weld(pin, q)
        pin.AssemblyLinearVelocity, pin.AssemblyAngularVelocity = speed, spin
        local after = "-4257.000,600.000,4300.000 3.000,4.000,0.000 3.000,4.000,0.000 3.000,10.000,0.000 3.000,-2.000,0.000 3.000,-2.000,0.000 3.000,10.000,0.000"
        check("welded then set", snap(pin, q), "Pin " .. after)
        pin.Anchored = false
        check("welded then set, released", snap(pin, q), "Q " .. after)

        pin, q = make(80)
        pin.Parent = workspace
        q.Parent = workspace
        weld(pin, q)
        q.AssemblyLinearVelocity, q.AssemblyAngularVelocity = speed, spin
        check("set through the free member", snap(pin, q), "Pin " .. after:gsub("4257", "4217"))
    "#));
}

/// Real 0.751 client: cutting the weld of that spinning anchored pair leaves
/// the anchored cube with its own rigid motion, (3, -2, 0) at its center, and
/// the freed cube with the motion its center had, (3, 10, 0) and the spin. A
/// cube taken out of the world instead reads no motion. A welded cube parented
/// in joins the anchored cube's rigid motion.
#[test]
fn cutting_or_joining_a_spinning_anchored_assembly_keeps_its_rigid_motion() {
    run(&format!("{HELPERS}{}", r#"
        local function f(v) return string.format("%.3f,%.3f,%.3f", v.X, v.Y, v.Z) end
        local function make(x)
            local b = CFrame.new(-4300 + x, 600, 4300)
            local pin = Instance.new("Part")
            pin.Size = Vector3.new(2, 2, 2)
            pin.Anchored = true
            pin.CFrame = b
            local q = Instance.new("Part")
            q.Size = Vector3.new(2, 2, 2)
            q.CFrame = b * CFrame.new(6, 0, 0)
            q.RootPriority = 100
            return pin, q
        end
        local function weld(pin, q, parent)
            local w = Instance.new("WeldConstraint")
            w.Part0, w.Part1 = pin, q
            w.Parent = parent or pin
            return w
        end
        local function snap(pin, q)
            return table.concat({f(pin.AssemblyCenterOfMass), f(pin.AssemblyLinearVelocity),
                f(q.AssemblyLinearVelocity), f(q.AssemblyAngularVelocity), f(pin.Velocity), f(q.Velocity)}, " ")
        end
        local spin, speed = Vector3.new(0, 0, 2), Vector3.new(3, 4, 0)

        local pin, q = make(0)
        pin.Parent = workspace
        q.Parent = workspace
        local w = weld(pin, q)
        pin.AssemblyLinearVelocity, pin.AssemblyAngularVelocity = speed, spin
        w:Destroy()
        check("cut", snap(pin, q), "-4300.000,600.000,4300.000 3.000,-2.000,0.000 3.000,10.000,0.000 0.000,0.000,2.000 3.000,-2.000,0.000 3.000,10.000,0.000")

        pin, q = make(40)
        pin.Parent = workspace
        pin.AssemblyLinearVelocity, pin.AssemblyAngularVelocity = speed, spin
        weld(pin, q, q)
        q.Parent = workspace
        check("parented in", snap(pin, q), "-4257.000,600.000,4300.000 3.000,10.000,0.000 3.000,10.000,0.000 0.000,0.000,2.000 3.000,4.000,0.000 3.000,16.000,0.000")

        pin, q = make(80)
        pin.Parent = workspace
        q.Parent = workspace
        weld(pin, q)
        pin.AssemblyLinearVelocity, pin.AssemblyAngularVelocity = speed, spin
        q.Parent = nil
        check("taken out", snap(pin, q), "-4220.000,600.000,4300.000 3.000,-2.000,0.000 0.000,0.000,0.000 0.000,0.000,0.000 3.000,-2.000,0.000 0.000,0.000,0.000")
    "#));
}

/// Real 0.751 client (24 Dec 2026): when every rank ties, the part created
/// last roots the assembly, whatever the names, places, parents, joints and
/// the order the parts were parented in.
#[test]
fn a_tied_assembly_is_rooted_on_its_newest_part() {
    run(&format!("{HELPERS}{}", r#"
        local slot = 0
        local function part(name, massless)
            local p = Instance.new("Part")
            p.Name = name
            p.Size = Vector3.new(2, 2, 2)
            p.Massless = massless or false
            return p
        end
        local function at(p, x)
            p.CFrame = CFrame.new(-4300 + slot * 40 + x, 900, 4300)
        end
        local function weld(a, b)
            local w = Instance.new("WeldConstraint")
            w.Part0, w.Part1 = a, b
            w.Parent = a
        end
        local function case(name, want, build)
            slot += 1
            local parts = build()
            local roots = {}
            for _, p in parts do
                table.insert(roots, p.AssemblyRootPart.Name)
            end
            check(name, table.concat(roots, ","), want)
            for _, p in parts do p:Destroy() end
        end
        case("child", "Q,Q", function()
            local P, Q = part("P"), part("Q")
            at(P, 0) at(Q, 4)
            weld(P, Q) Q.Parent = P P.Parent = workspace
            return {P, Q}
        end)
        case("parented in reverse", "Q,Q", function()
            local P, Q = part("P"), part("Q")
            at(P, 0) at(Q, 4)
            Q.Parent = workspace P.Parent = workspace
            weld(Q, P)
            return {P, Q}
        end)
        case("first on the right", "Q,Q", function()
            local P, Q = part("P"), part("Q")
            at(P, 4) at(Q, 0)
            P.Parent = workspace Q.Parent = workspace
            weld(P, Q)
            return {P, Q}
        end)
        case("massless", "Q,Q", function()
            local P, Q = part("P", true), part("Q", true)
            at(P, 0) at(Q, 4)
            P.Parent = workspace Q.Parent = workspace
            weld(P, Q)
            return {P, Q}
        end)
        case("renamed", "A,A", function()
            local Z, A = part("Z"), part("A")
            at(Z, 0) at(A, 4)
            Z.Parent = workspace A.Parent = workspace
            weld(Z, A)
            return {Z, A}
        end)
        case("middle made last", "B,B,B", function()
            local A, C = part("A"), part("C")
            at(A, 0) at(C, 8)
            local B = part("B")
            at(B, 4)
            A.Parent = workspace B.Parent = workspace C.Parent = workspace
            weld(A, B) weld(B, C)
            return {A, B, C}
        end)
        case("clones", "R,R,R", function()
            local P = part("P")
            at(P, 0)
            local Q = P:Clone()
            Q.Name = "Q"
            at(Q, 4)
            local R = P:Clone()
            R.Name = "R"
            at(R, 8)
            P.Parent = workspace Q.Parent = workspace R.Parent = workspace
            weld(R, Q) weld(Q, P)
            return {P, Q, R}
        end)
        case("motor", "Q,Q", function()
            local P, Q = part("P"), part("Q")
            at(P, 0) at(Q, 4)
            P.Parent = workspace Q.Parent = workspace
            local m = Instance.new("Motor6D")
            m.Part0, m.Part1 = P, Q
            m.C0 = CFrame.new(2, 0, 0) m.C1 = CFrame.new(-2, 0, 0)
            m.Parent = P
            return {P, Q}
        end)
    "#));
}
