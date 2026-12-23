//! Physical members a script reads the way a real 0.751 client shows them:
//! Terrain's Anchored, Constraint.Active, derived model pivots and the Mass
//! of parts whose assembly sheds it. Every expected value below was read on a
//! real 0.751 client in Work at a Pizza Place, 23 Dec 2026, from the same
//! constructions.
use super::world::{World, WorldRef};
use mlua::Lua;
use serde_json::{json, Value as Json};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

/// This client's network id in the fixtures, and another client's.
const LOCAL_PEER: u64 = 7;
const OTHER_PEER: u64 = 9;

fn projected_view(snapshot: &Json) -> crate::engine_world_view::SharedProjectedWorldView {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    let schema = rove_client_core::schema::Schema {
        version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![], events: vec![],
        strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0,
    };
    let store = rove_client_core::world::WorldStore::from_snapshot(snapshot).unwrap();
    SharedWorldView::projected(store.view(), ProjectionContext::new(&schema, HashMap::new()).unwrap())
}

/// The same received nodes as a plain world and as a projected (live) one,
/// whose received instances are stubs over the view.
fn worlds(nodes: &[Json]) -> Vec<WorldRef> {
    worlds_with(nodes, &[])
}

/// `worlds` with more services (name, id) and the local player's id.
fn worlds_with(nodes: &[Json], services: &[(&str, &str)]) -> Vec<WorldRef> {
    let snapshot = |nodes: &[Json]| {
        let mut s = json!({"version":1,"sequence":1,"services":{"Workspace":"ws","ReplicatedStorage":"rs",
            "MaterialService":"ms"},"client_scope":LOCAL_PEER,"initial_replication_complete":true,"nodes":nodes});
        for (name, id) in services {
            s["services"][*name] = json!(id);
        }
        if !services.is_empty() {
            s["local_player"] = json!("me");
        }
        s
    };
    let view = projected_view(&snapshot(nodes));
    vec![
        Rc::new(RefCell::new(World::from_snapshot(&snapshot(nodes), None).unwrap())),
        Rc::new(RefCell::new(World::from_snapshot(&snapshot(&[]), Some(&view)).unwrap())),
    ]
}

fn run(world: &WorldRef, source: &str) -> mlua::Result<()> {
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, world)?;
    lua.load(HELPERS).exec()?;
    lua.load(source).exec()
}

fn node(id: &str, class: &str, parent: &str, properties: Json) -> Json {
    json!({"id":id,"class_name":class,"name":id,"parent":parent,"properties":properties,
        "server_owned":true,"received_creation_complete":true})
}

fn base_nodes() -> Vec<Json> {
    vec![
        json!({"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true}),
        node("ws", "Workspace", "game", json!({})),
        node("rs", "ReplicatedStorage", "game", json!({})),
        node("ms", "MaterialService", "game", json!({})),
    ]
}

fn at(x: f64, y: f64, z: f64) -> Json {
    json!({"$cframe":{"position":[x,y,z],"rotation":[1,0,0,0,1,0,0,0,1]}})
}

/// Lua helpers shared by the scripts below.
const HELPERS: &str = r#"
    function part(size, cframe, name, parent, props)
        local p = Instance.new(props and props.class or "Part")
        p.Anchored = true p.Size = size p.CFrame = cframe p.Name = name or "Part"
        for k, v in props or {} do if k ~= "class" then p[k] = v end end
        p.Parent = parent
        return p
    end
    function weld(a, b)
        local w = Instance.new("WeldConstraint") w.Part0 = a w.Part1 = b w.Parent = a
        return w
    end
    function near(v, want, what)
        assert(math.abs(v - want) < 1e-3, (what or "value") .. " " .. tostring(v) .. " ~= " .. tostring(want))
    end
    -- The CFrame a real client printed, as position and ToOrientation angles.
    function cframe_is(cf, want, what)
        local rx, ry, rz = cf:ToOrientation()
        local got = {cf.X, cf.Y, cf.Z, rx, ry, rz}
        for i = 1, 6 do
            assert(math.abs(got[i] - want[i]) < 2e-3, string.format("%s: %.4f,%.4f,%.4f;%.4f,%.4f,%.4f",
                what, got[1], got[2], got[3], got[4], got[5], got[6]))
        end
    end
"#;

/// Terrain reads Anchored true on every route a script can take to it,
/// whether the server sent false (Brookhaven) or nothing at all (Work at a
/// Pizza Place, where Rove read the BasePart default false from the received
/// Terrain until something wrote to it), as the real client does.
#[test]
fn terrain_reads_anchored_on_every_route() -> mlua::Result<()> {
    for sent in [json!({"Anchored":false,"Decoration":true}), json!({"Decoration":true,"WaterWaveSize":0.15})] {
        let mut nodes = base_nodes();
        nodes.push(node("t", "Terrain", "ws", sent.clone()));
        nodes.push(node("p", "Part", "ws", json!({"Anchored":false,"CFrame":at(0., 5., 0.)})));
        terrain_routes(&nodes).map_err(|e| mlua::Error::RuntimeError(format!("sent {sent}: {e}")))?;
    }
    Ok(())
}

fn terrain_routes(nodes: &[Json]) -> mlua::Result<()> {
    for world in worlds(nodes) {
        run(&world, r#"
            local found
            for _, d in game:GetDescendants() do
                local ok = pcall(function() return d:GetFullName(), d.ClassName end)
                if ok and d.ClassName == "Terrain" then found = d end
            end
            -- other classes first, then the Terrain through a dynamic key
            local p = workspace.p
            for _, key in {"Anchored", "Massless", "AssemblyMass", "AssemblyRootPart"} do
                pcall(function() return p[key] end)
            end
            local key = "Anchored"
            local ok, first = pcall(function() return found[key] end)
            assert(ok and first == true, tostring(first))
            assert(found.Anchored == true and workspace.Terrain.Anchored == true)
            assert(workspace:FindFirstChildOfClass("Terrain").Anchored == true)
            assert(gethiddenproperty(found, "Anchored") == true)
            workspace.Terrain.Anchored = false
            assert(found.Anchored == true)
        "#)?;
    }
    Ok(())
}

/// A part whose rigid assembly sheds its mass (Massless, or worn in an
/// Accessory) reads Mass and GetMass 0 while another part is the assembly's
/// root, and adds nothing to AssemblyMass; alone, as the root, outside a
/// WorldRoot or once its weld is off it reads its full mass.
#[test]
fn shed_mass_reads_zero_off_the_assembly_root() -> mlua::Result<()> {
    for world in worlds(&base_nodes()) {
        run(&world, r#"
            local O = CFrame.new(0, 50, 0)
            local A = part(Vector3.new(2, 2, 2), O, "A", workspace)
            local B = part(Vector3.new(1, 1, 1), O * CFrame.new(2, 0, 0), "B", workspace, {Massless = true})
            near(B.Mass, 0.7, "lone massless")
            A.Anchored = false B.Anchored = false
            local w = weld(A, B)
            near(B.Mass, 0, "welded massless") near(B:GetMass(), 0, "GetMass")
            near(A.Mass, 5.6, "root") near(A.AssemblyMass, 5.6, "AssemblyMass")
            w.Enabled = false near(B.Mass, 0.7, "weld disabled")
            w.Enabled = true near(B.Mass, 0, "weld enabled")
            A.Parent = game:GetService("ReplicatedStorage") B.Parent = A.Parent
            near(B.Mass, 0.7, "outside a WorldRoot")
            A.Parent = workspace B.Parent = workspace
            near(B.Mass, 0, "back in Workspace")
            w:Destroy() near(B.Mass, 0.7, "weld removed")
            -- welded to an anchored part, or as the root of an all-massless pair
            local C = part(Vector3.new(2, 2, 2), O * CFrame.new(10, 0, 0), "C", workspace)
            local D = part(Vector3.new(1, 1, 1), O * CFrame.new(12, 0, 0), "D", workspace, {Massless = true})
            D.Anchored = false weld(C, D)
            near(D.Mass, 0, "massless on an anchored part")
            local E = part(Vector3.new(2, 2, 2), O * CFrame.new(20, 0, 0), "E", workspace, {Massless = true})
            local F = part(Vector3.new(1, 1, 1), O * CFrame.new(22, 0, 0), "F", workspace, {Massless = true})
            E.Anchored = false F.Anchored = false weld(E, F)
            assert(E.AssemblyRootPart == E)
            near(E.Mass, 5.6, "massless root") near(F.Mass, 0, "massless off the root")
            -- an anchored massless root keeps its mass
            local G = part(Vector3.new(2, 2, 2), O * CFrame.new(30, 0, 0), "G", workspace, {Massless = true})
            local H = part(Vector3.new(1, 1, 1), O * CFrame.new(32, 0, 0), "H", workspace)
            H.Anchored = false weld(G, H)
            near(G.Mass, 5.6, "anchored massless root") near(H.Mass, 0.7, "beside an anchored root")
            -- a massless VehicleSeat welded into a car
            local body = part(Vector3.new(4, 1, 8), O * CFrame.new(40, 0, 0), "Body", workspace)
            local seat = part(Vector3.new(2, 1, 2), O * CFrame.new(40, 1, 0), "Seat", workspace,
                {class = "VehicleSeat", Massless = true})
            body.Anchored = false seat.Anchored = false weld(body, seat)
            near(seat.Mass, 0, "massless VehicleSeat")
        "#)?;
    }
    Ok(())
}

/// A received massless seat welded into a received vehicle reads Mass 0 (the
/// wdb dump, Brookhaven's HelicopterRich PilotSeat: Massless, its assembly
/// rooted at the Plate, Mass 0 on a real 0.751 client where Rove read
/// 0.17494), and the vehicle's AssemblyMass leaves it out.
#[test]
fn received_massless_seat_reads_zero_mass() -> mlua::Result<()> {
    let mut nodes = base_nodes();
    nodes.push(node("Heli", "Model", "ws", json!({})));
    nodes.push(node("Plate", "Part", "Heli", json!({"Anchored":false,"CFrame":at(0., 50., 0.),
        "Size":{"$vector3":[4,1,8]}})));
    nodes.push(node("PilotSeat", "VehicleSeat", "Heli", json!({"Anchored":false,"Massless":true,
        "CFrame":at(0., 50.55, 0.),"Size":{"$vector3":[2.154,0.05385,2.154]}})));
    nodes.push(node("Weld", "WeldConstraint", "Plate", json!({"Part0":{"$ref":"Plate"},"Part1":{"$ref":"PilotSeat"},
        "Enabled":true})));
    for world in worlds(&nodes) {
        run(&world, r#"
            local seat, plate = workspace.Heli.PilotSeat, workspace.Heli.Plate
            assert(seat.AssemblyRootPart == plate, tostring(seat.AssemblyRootPart))
            near(seat.Mass, 0, "PilotSeat Mass") near(seat:GetMass(), 0, "PilotSeat GetMass")
            near(plate.Mass, 22.4, "Plate Mass") near(seat.AssemblyMass, 22.4, "AssemblyMass")
        "#)?;
    }
    Ok(())
}

/// Accessories shed their parts' mass once welded to a body: a worn Handle
/// (Massless false) reads Mass 0 and the character's AssemblyMass is its body
/// parts' alone, as is a part inside the accessory, and an Accessory welded to
/// any free part. A loose Accessory, or a plain part welded to the character,
/// keeps its mass.
#[test]
fn worn_accessory_parts_shed_their_mass() -> mlua::Result<()> {
    for world in worlds(&base_nodes()) {
        run(&world, r#"
            local O = CFrame.new(0, 80, 0)
            local char = Instance.new("Model") char.Name = "Rig"
            Instance.new("Humanoid").Parent = char
            local hrp = part(Vector3.new(2, 2, 1), O, "HumanoidRootPart", char)
            local head = part(Vector3.new(2, 1, 1), O * CFrame.new(0, 1.5, 0), "Head", char)
            char.PrimaryPart = hrp
            char.Parent = workspace
            hrp.Anchored = false head.Anchored = false
            weld(hrp, head)
            near(hrp.AssemblyMass, 4.2, "body")
            local hat = Instance.new("Accessory") hat.Parent = char
            local handle = part(Vector3.new(1, 1, 1), O * CFrame.new(0, 2.5, 0), "Handle", hat)
            local extra = part(Vector3.new(1, 1, 1), O * CFrame.new(0, 3.5, 0), "Extra", hat)
            handle.Anchored = false extra.Anchored = false
            assert(handle.Massless == false)
            weld(head, handle) weld(handle, extra)
            near(handle.Mass, 0, "worn Handle") near(handle:GetMass(), 0, "worn Handle GetMass")
            near(extra.Mass, 0, "part in the accessory")
            near(hrp.AssemblyMass, 4.2, "character with an accessory")
            local plain = part(Vector3.new(1, 1, 1), O * CFrame.new(0, 0, 2), "Plain", char)
            plain.Anchored = false weld(hrp, plain)
            near(plain.Mass, 0.7, "plain part on the character")
            near(hrp.AssemblyMass, 4.9, "character with a plain part")
            -- an Accessory welded to a free part, no Humanoid anywhere
            local block = part(Vector3.new(2, 2, 2), O * CFrame.new(10, 0, 0), "Block", workspace)
            local cap = Instance.new("Accessory") cap.Parent = workspace
            local capHandle = part(Vector3.new(1, 1, 1), O * CFrame.new(10, 1.5, 0), "Handle", cap)
            block.Anchored = false capHandle.Anchored = false weld(block, capHandle)
            near(capHandle.Mass, 0, "accessory on a free part")
            near(block.AssemblyMass, 5.6, "free part with an accessory")
            -- a loose Accessory is its own root
            local loose = Instance.new("Accessory") loose.Parent = workspace
            local looseHandle = part(Vector3.new(1, 1, 1), O * CFrame.new(20, 0, 0), "Handle", loose)
            looseHandle.Anchored = false
            near(looseHandle.Mass, 0.7, "loose accessory")
            -- a 4-stud Handle welded to a 1-stud part is passed over for root like a
            -- Massless part (the review's bigHat row: Handle Mass 0, AssemblyMass
            -- 0.7, AssemblyRootPart the small part)
            local small = part(Vector3.new(1, 1, 1), O * CFrame.new(30, 0, 0), "Small", workspace)
            local big = Instance.new("Accessory") big.Parent = workspace
            local bigHandle = part(Vector3.new(4, 4, 4), O * CFrame.new(30, 2.5, 0), "Handle", big)
            small.Anchored = false bigHandle.Anchored = false weld(small, bigHandle)
            assert(bigHandle.AssemblyRootPart == small, "root " .. tostring(bigHandle.AssemblyRootPart))
            near(bigHandle.Mass, 0, "big Handle") near(bigHandle:GetMass(), 0, "big Handle GetMass")
            near(small.Mass, 0.7, "small part") near(bigHandle.AssemblyMass, 0.7, "AssemblyMass with a big Handle")
        "#)?;
    }
    Ok(())
}

/// NoCollisionConstraint has no Active member: "Active is not a valid member
/// of NoCollisionConstraint" (the R15 character's HandNoCollision).
#[test]
fn no_collision_constraint_has_no_active_member() -> mlua::Result<()> {
    for world in worlds(&base_nodes()) {
        run(&world, r#"
            local a = part(Vector3.new(1, 1, 1), CFrame.new(0, 10, 0), "A", workspace)
            local b = part(Vector3.new(1, 1, 1), CFrame.new(3, 10, 0), "B", workspace)
            a.Anchored = false
            local nc = Instance.new("NoCollisionConstraint") nc.Part0 = a nc.Part1 = b nc.Parent = a
            local ok, e = pcall(function() return nc.Active end)
            assert(not ok and tostring(e):find("Active is not a valid member of NoCollisionConstraint"), tostring(e))
            assert(nc.Enabled == true)
        "#)?;
    }
    Ok(())
}

/// Constraint.Active between this client's parts, anchored parts, one
/// assembly, and free parts another machine simulates. Each `probe` is an
/// AlignOrientation alone on the part: it reads false once the part's
/// mechanism takes in a free part this client does not own (the or4 M row:
/// lvRelA1=ff noCollision=t vfA0=tt chain=fff toAnchored=tt disabledLink=ft
/// avRelA1Reaction=ff apTwo=tt lvWorld=tt torqueA0=tt).
#[test]
fn constraint_active_follows_who_simulates_the_mechanism() -> mlua::Result<()> {
    let mut nodes = base_nodes();
    nodes.push(node("Theirs", "Part", "ws", json!({"Anchored":false,"NetworkOwnerV3":OTHER_PEER,
        "CFrame":at(0., 20., 40.),"Size":{"$vector3":[2,2,2]}})));
    nodes.push(node("Server", "Part", "ws", json!({"Anchored":false,"CFrame":at(0., 20., 60.),
        "Size":{"$vector3":[2,2,2]}})));
    nodes.push(node("Mine", "Part", "ws", json!({"Anchored":false,"NetworkOwnerV3":LOCAL_PEER,
        "CFrame":at(0., 20., 50.),"Size":{"$vector3":[2,2,2]}})));
    for world in worlds(&nodes) {
        run(&world, r#"
            local n = 0
            local function free() n += 1 local p = part(Vector3.new(1, 1, 1), CFrame.new(n * 3, 20, 0), "P" .. n, workspace) p.Anchored = false return p end
            local function att(p) local a = Instance.new("Attachment") a.Parent = p return a end
            local function con(class, a0, a1, props)
                local c = Instance.new(class) c.Attachment0 = a0 c.Attachment1 = a1
                for k, v in props or {} do c[k] = v end
                c.Parent = a0.Parent
                return c
            end
            local function probe(p) return con("AlignOrientation", att(p), nil, {Mode = Enum.OrientationAlignmentMode.OneAttachment}) end
            local function row(name, want, ...)
                local got = ""
                for _, c in {...} do got ..= (c.Active and "t" or "f") end
                assert(got == want, name .. " " .. got .. " ~= " .. want)
            end
            local theirs = workspace.Theirs
            local fa = att(theirs)
            local anchored = part(Vector3.new(1, 1, 1), CFrame.new(0, 20, -10), "Anchored", workspace)
            local aa = att(anchored)
            local p1 = free() row("lvRelA1", "ff", con("LinearVelocity", att(p1), fa, {RelativeTo = Enum.ActuatorRelativeTo.Attachment1}), probe(p1))
            local p2 = free() local nc = Instance.new("NoCollisionConstraint") nc.Part0 = p2 nc.Part1 = theirs nc.Parent = p2 row("noCollision", "t", probe(p2))
            local p3 = free() row("vfA0", "tt", con("VectorForce", att(p3), fa), probe(p3))
            local p4, p5 = free(), free()
            row("chain", "fff", con("RopeConstraint", att(p4), att(p5)), con("RopeConstraint", att(p5), fa), probe(p4))
            local p6 = free() row("toAnchored", "tt", con("RopeConstraint", att(p6), aa), probe(p6))
            local p7 = free() row("disabledLink", "ft", con("RopeConstraint", att(p7), fa, {Enabled = false}), probe(p7))
            local p8 = free() row("avRelA1Reaction", "ff", con("AngularVelocity", att(p8), fa,
                {RelativeTo = Enum.ActuatorRelativeTo.Attachment1, ReactionTorqueEnabled = true}), probe(p8))
            local p9 = free() row("apTwo", "tt", con("AlignPosition", att(p9), fa), probe(p9))
            local p10 = free() row("lvWorld", "tt", con("LinearVelocity", att(p10), fa, {RelativeTo = Enum.ActuatorRelativeTo.World}), probe(p10))
            local p11 = free() row("torqueA0", "tt", con("Torque", att(p11), fa), probe(p11))
            -- another client's free part alone, a free server part whose owner never
            -- arrived, and a received part this client owns
            row("theirs", "f", probe(theirs))
            row("serverPart", "ff", probe(workspace.Server), con("LinearVelocity", att(workspace.Server), nil))
            row("mine", "t", probe(workspace.Mine))
            row("ropeToMine", "tt", con("RopeConstraint", att(free()), att(workspace.Mine)), probe(workspace.Mine))
            -- the or1 C rows: both parts anchored, one assembly, Attachment0's part anchored
            local b1, b2 = part(Vector3.new(1, 1, 1), CFrame.new(0, 30, 0), "B1", workspace), part(Vector3.new(1, 1, 1), CFrame.new(3, 30, 0), "B2", workspace)
            row("bothAnchored", "ffff", con("RopeConstraint", att(b1), att(b2)), con("VectorForce", att(b1), att(b2)),
                con("AlignPosition", att(b1), att(b2)), con("LinearVelocity", att(b1), att(b2)))
            local s1, s2 = free(), free() weld(s1, s2)
            row("sameAssembly", "fffftt", con("RopeConstraint", att(s1), att(s2)), con("VectorForce", att(s1), att(s2)),
                con("Torque", att(s1), att(s2)), con("AlignPosition", att(s1), att(s2)),
                con("LinearVelocity", att(s1), att(s2)), con("AngularVelocity", att(s1), att(s2)))
            local f1 = free()
            row("aAnchored", "ttttff", con("RopeConstraint", aa, att(f1)), con("VectorForce", aa, att(f1)),
                con("Torque", aa, att(f1)), con("AlignPosition", aa, att(f1)),
                con("LinearVelocity", aa, att(f1)), con("AngularVelocity", aa, att(f1)))
            row("weldOnTheirs", "t", weld(theirs, free()))
        "#)?;
    }
    Ok(())
}

/// A model with no WorldPivotData of its own pivots on the centre of its
/// parts' bounds, turned like its PrimaryPart or else like the part with the
/// widest world footprint (X by Z extent); GetBoundingBox turns like
/// GetPivot. The or2 P rows.
#[test]
fn derived_world_pivot_turns_like_the_widest_part() -> mlua::Result<()> {
    for world in worlds(&base_nodes()) {
        run(&world, r#"
            local BASEY = 3000
            local O = CFrame.new(20, BASEY + 20, 40)
            local R1 = CFrame.Angles(0, math.rad(30), 0)
            local R2 = CFrame.Angles(math.rad(45), 0, math.rad(10))
            local R3 = CFrame.Angles(0, 0, math.rad(20))
            local z = 0
            local function at(dx) return O * CFrame.new(dx, 0, z) end
            local function model(cls, name) local m = Instance.new(cls) m.Name = name return m end
            local function pv(m, wp, gp, bb, size, what)
                cframe_is(m.WorldPivot, wp, what .. " WorldPivot")
                cframe_is(m:GetPivot(), gp, what .. " GetPivot")
                local bcf, bsz = m:GetBoundingBox()
                cframe_is(bcf, bb, what .. " bounding box")
                assert((bsz - size).Magnitude < 2e-3, what .. " size " .. tostring(bsz))
            end
            local a = model("Model", "Tie12")
            part(Vector3.new(2, 2, 2), at(0) * R1, "P1", a) part(Vector3.new(2, 2, 2), at(5) * R2, "P2", a)
            a.Parent = workspace
            local wide = {22.9605, 3020, 40.1541, 0, 0.5236, 0}
            pv(a, wide, wide, wide, Vector3.new(6.9737, 3.0525, 5.2274), "tie.R1first")
            z = 10 local b = model("Model", "Tie21")
            part(Vector3.new(2, 2, 2), at(0) * R2, "P2", b) part(Vector3.new(2, 2, 2), at(5) * R1, "P1", b)
            b.Parent = workspace
            wide = {22.0395, 3020, 49.8459, 0, 0.5236, 0}
            pv(b, wide, wide, wide, Vector3.new(6.9737, 3.0525, 5.2274), "tie.R2first")
            -- the part's footprint, not its volume, face area, mass, name or class
            z = 20 local c1 = model("Model", "Metric1")
            part(Vector3.new(10, 10, 0.2), at(0) * R1, "FlatConcrete", c1, {Material = Enum.Material.Concrete})
            part(Vector3.new(3, 3, 3), at(10) * R2, "CubePlastic", c1)
            c1.Parent = workspace
            wide = {24.5252, 3020, 61.7123, 0, 0.5236, 0}
            pv(c1, wide, wide, wide, Vector3.new(16.1256, 10, 7.691), "metric.flatConcrete_vs_cubePlastic")
            z = 60 local d1 = model("Model", "HrpName")
            part(Vector3.new(2, 2, 1), at(0) * R1, "HumanoidRootPart", d1) part(Vector3.new(5, 5, 1), at(8) * R2, "Big", d1)
            d1.Parent = workspace
            wide = {24.7243, 3019.7144, 99.7144, 0.7854, 0, 0.1745}
            pv(d1, wide, wide, wide, Vector3.new(11.5921, 5.3422, 2.7337), "name.HumanoidRootPart_vs_big")
            z = 80 local d3 = model("Model", "Wedge")
            part(Vector3.new(4, 4, 4), at(0) * R1, "Wedge", d3, {class = "WedgePart"}) part(Vector3.new(3.5, 3.5, 3.5), at(8) * R2, "Cube", d3)
            d3.Parent = workspace
            wide = {24.6352, 3020, 120.2238, 0, 0.5236, 0}
            pv(d3, wide, wide, wide, Vector3.new(11.8045, 5.3419, 9.0229), "shape.wedge64_vs_cube43")
            -- a PrimaryPart turns the derived pivot like itself, wherever it moves
            z = 100 local e = model("Model", "PPSmall")
            local small = part(Vector3.new(1, 1, 1), at(0) * R1, "Small", e) part(Vector3.new(4, 4, 4), at(6) * R2, "Large", e)
            e.PrimaryPart = small e.Parent = workspace
            wide = {24.9456, 3020, 140.5826, 0, 0.5236, 0}
            pv(e, wide, {20, 3020, 140, 0, 0.5236, 0}, wide, Vector3.new(8.9833, 6.105, 6.9547), "pp.smallNotLargest")
            small.CFrame = at(1) * R3
            wide = {24.7643, 3019.5503, 140, 0, 0, 0.3491}
            pv(e, wide, {21, 3020, 140, 0, 0, 0.3491}, wide, Vector3.new(7.767, 6.3987, 6.105), "pp.smallMoved")
            e.PrimaryPart = nil
            wide = {24.2373, 3019.7803, 139.7802, 0.7854, 0, 0.1745}
            pv(e, wide, wide, wide, Vector3.new(7.5799, 4, 4), "pp.cleared")
            -- a Tool pivots on its Handle; its WorldPivot ignores it
            z = 110 local t = model("Tool", "ToolSmallHandle")
            part(Vector3.new(1, 1, 1), at(0) * R1, "Handle", t) part(Vector3.new(4, 4, 4), at(6) * R2, "Large", t)
            t.Parent = workspace
            local toolPivot = {23.7028, 3019.7136, 149.7136, 0.7854, 0, 0.1745}
            pv(t, toolPivot, {20, 3020, 150, 0, 0.5236, 0}, {24.9456, 3020, 150.5826, 0, 0.5236, 0},
                Vector3.new(8.9833, 6.105, 6.9547), "tool.smallHandle")
            t.Handle.PivotOffset = CFrame.new(0, 2, 0) * R3
            pv(t, toolPivot, {20, 3022, 150, 0, 0.5236, 0.3491}, {25.0352, 3019.5994, 150.5309, 0, 0.5236, 0.3491},
                Vector3.new(8.704, 6.095, 6.9547), "tool.handlePivotOffset")
            t.WorldPivot = CFrame.new(5, BASEY + 5, 5)
            pv(t, {5, 3005, 5, 0, 0, 0}, {20, 3022, 150, 0, 0.5236, 0.3491}, {25.0352, 3019.5994, 150.5309, 0, 0.5236, 0.3491},
                Vector3.new(8.704, 6.095, 6.9547), "tool.wpSet")
            -- only a Tool's own child named Handle counts
            z = 120 local h = model("Model", "ModelHandle")
            part(Vector3.new(1, 1, 1), at(0) * R1, "Handle", h) part(Vector3.new(4, 4, 4), at(6) * R2, "Large", h)
            h.Parent = workspace
            wide = {23.7028, 3019.7136, 159.7136, 0.7854, 0, 0.1745}
            pv(h, wide, wide, wide, Vector3.new(8.6653, 4, 4), "model.smallHandle")
            z = 130 local t2 = model("Tool", "ToolNestedHandle")
            local f = Instance.new("Folder") f.Parent = t2
            part(Vector3.new(1, 1, 1), at(0) * R1, "Handle", f) part(Vector3.new(4, 4, 4), at(6) * R2, "Large", t2)
            t2.Parent = workspace
            wide = {23.7028, 3019.7136, 169.7136, 0.7854, 0, 0.1745}
            pv(t2, wide, wide, wide, Vector3.new(8.6653, 4, 4), "tool.nestedHandle")
        "#)?;
    }
    Ok(())
}

/// Parts with exactly the same footprint: the first one depth-first in child
/// order turns the pivot (the or4 P rows, a Folder listed first counting its
/// part first). A WorldModel derives its pivot like a Model; an empty model
/// pivots on the origin.
#[test]
fn derived_world_pivot_ties_go_to_the_first_part_depth_first() -> mlua::Result<()> {
    for world in worlds(&base_nodes()) {
        run(&world, r#"
            local BASEY = 3000
            local O = CFrame.new(20, BASEY + 20, 40)
            local R1 = CFrame.Angles(0, math.rad(30), 0)
            local R2 = CFrame.Angles(math.rad(45), 0, math.rad(10))
            local Y90 = CFrame.fromMatrix(Vector3.zero, Vector3.new(0, 0, -1), Vector3.new(0, 1, 0))
            local z = 0
            local function at(dx) return O * CFrame.new(dx, 0, z) end
            local function pv(m, want, what)
                cframe_is(m.WorldPivot, want, what .. " WorldPivot")
                cframe_is(m:GetPivot(), want, what .. " GetPivot")
                cframe_is((m:GetBoundingBox()), want, what .. " bounding box")
            end
            local thin, flat = Vector3.new(1, 10, 20), Vector3.new(20, 10, 1)
            local m = Instance.new("Model")
            part(thin, at(0), "A", m) part(thin, at(30) * Y90, "B", m)
            m.Parent = workspace pv(m, {39.75, 3020, 40, 0, 0, 0}, "tie.identFirst") z += 40
            m = Instance.new("Model")
            part(thin, at(30) * Y90, "B", m) part(thin, at(0), "A", m)
            m.Parent = workspace pv(m, {39.75, 3020, 80, 0, 1.5708, 0}, "tie.yawFirst") z += 40
            m = Instance.new("Model")
            part(flat, at(0) * Y90, "C", m) part(flat, at(30), "D", m)
            m.Parent = workspace pv(m, {39.75, 3020, 120, 0, 1.5708, 0}, "tie2.yawFirst") z += 40
            m = Instance.new("Model")
            part(flat, at(30), "D", m) part(flat, at(0) * Y90, "C", m)
            m.Parent = workspace pv(m, {39.75, 3020, 160, 0, 0, 0}, "tie2.identFirst") z += 40
            m = Instance.new("Model")
            local f = Instance.new("Folder") f.Parent = m
            part(thin, at(0), "A", f) part(thin, at(30) * Y90, "B", m)
            m.Parent = workspace pv(m, {39.75, 3020, 200, 0, 0, 0}, "tie.folderIdentFirst") z += 40
            m = Instance.new("Model")
            part(thin, at(30) * Y90, "B", m)
            f = Instance.new("Folder") f.Parent = m
            part(thin, at(0), "A", f)
            m.Parent = workspace pv(m, {39.75, 3020, 240, 0, 1.5708, 0}, "tie.yawFirstFolderLast") z += 40
            m = Instance.new("Model")
            part(thin, at(0) * Y90, "B1", m) part(thin, at(30), "A", m) part(thin, at(60) * Y90, "B2", m)
            m.Parent = workspace pv(m, {50, 3020, 280, 0, 1.5708, 0}, "tie3.yawIdentYaw") z += 40
            local wm = Instance.new("WorldModel") wm.Parent = workspace
            part(Vector3.new(1, 1, 1), at(0) * R1, "Small", wm) part(Vector3.new(4, 4, 4), at(6) * R2, "Large", wm)
            pv(wm, {23.7028, 3019.7136, 319.7136, 0.7854, 0, 0.1745}, "worldModel")
            local empty = Instance.new("Model") empty.Parent = workspace
            cframe_is(empty.WorldPivot, {0, 0, 0, 0, 0, 0}, "empty model")
        "#)?;
    }
    Ok(())
}

/// A received character keeps the WorldPivotData the server sent beside the
/// HumanoidRootPart it pivots on (the or4 character row: WorldPivot 47.5,
/// 3.74, 168.77 turned half a turn while GetPivot follows the root at 185).
#[test]
fn received_character_world_pivot_stays_where_the_server_put_it() -> mlua::Result<()> {
    let half = json!({"$cframe":{"position":[47.5,3.74,168.77],"rotation":[-1,0,0,0,1,0,0,0,-1]}});
    let root = json!({"$cframe":{"position":[47.4376,3.55,185.0548],"rotation":[-1,0,0,0,1,0,0,0,-1]}});
    let mut nodes = base_nodes();
    nodes.push(node("Rig", "Model", "ws", json!({"PrimaryPart":{"$ref":"HumanoidRootPart"},"WorldPivotData":half})));
    nodes.push(node("Humanoid", "Humanoid", "Rig", json!({})));
    nodes.push(node("HumanoidRootPart", "Part", "Rig", json!({"Anchored":false,"CFrame":root,
        "Size":{"$vector3":[2,2,1]}})));
    for world in worlds(&nodes) {
        run(&world, r#"
            local rig = workspace.Rig
            local wp = rig.WorldPivot
            assert((wp.Position - Vector3.new(47.5, 3.74, 168.77)).Magnitude < 1e-3, tostring(wp))
            assert(wp.LookVector:Dot(Vector3.new(0, 0, 1)) > 0.9999, tostring(wp))
            assert((rig:GetPivot().Position - Vector3.new(47.4376, 3.55, 185.0548)).Magnitude < 1e-3, tostring(rig:GetPivot()))
            -- PivotTo its own pivot leaves the WorldPivot there (the review's PV row)
            local gp = rig:GetPivot()
            rig:PivotTo(gp)
            local after = rig.WorldPivot
            assert((after.Position - gp.Position).Magnitude < 1e-3, tostring(after))
            assert(after.LookVector:Dot(gp.LookVector) > 0.9999, tostring(after))
        "#)?;
    }
    Ok(())
}

/// PivotTo leaves a model's WorldPivot exactly at the target, whatever the
/// model pivots on: a Tool on its Handle and a Model on its PrimaryPart, with
/// or without a WorldPivot set beforehand, as well as a model with neither,
/// whose WorldPivot then stays put while a part moves. A model's derived
/// pivot also turns like the widest part inside a nested Model, whatever
/// WorldPivot that inner model has. Every value was read on a real 0.751
/// client in Work at a Pizza Place, 23 Dec 2026 (the review's PT rows).
#[test]
fn pivot_to_leaves_the_world_pivot_at_the_target() -> mlua::Result<()> {
    for world in worlds(&base_nodes()) {
        run(&world, r#"
            local BASEY = 3000
            local O = CFrame.new(20, BASEY + 20, 40)
            local R1 = CFrame.Angles(0, math.rad(30), 0)
            local R2 = CFrame.Angles(math.rad(45), 0, math.rad(10))
            local R3 = CFrame.Angles(0, 0, math.rad(20))
            local T = CFrame.new(-30, BASEY + 40, -30) * CFrame.Angles(0, math.rad(60), 0)
            local t = {-30, 3040, -30, 0, 1.0472, 0}
            local z = 0
            local function at(dx) return O * CFrame.new(dx, 0, z) end
            local function pair(cls)
                local m = Instance.new(cls)
                local s = part(Vector3.new(1, 1, 1), at(0) * R1, cls == "Tool" and "Handle" or "Small", m)
                local l = part(Vector3.new(4, 4, 4), at(6) * R2, "Large", m)
                return m, s, l
            end
            local function pv(m, wp, gp, bb, size, what)
                cframe_is(m.WorldPivot, wp, what .. " WorldPivot")
                cframe_is(m:GetPivot(), gp, what .. " GetPivot")
                local bcf, bsz = m:GetBoundingBox()
                cframe_is(bcf, bb, what .. " bounding box")
                assert((bsz - size).Magnitude < 2e-3, what .. " size " .. tostring(bsz))
            end
            local box = Vector3.new(8.9833, 6.1050, 6.9547)
            local moved = {-25.4257, 3040, -31.9682, 0, 1.0472, 0}
            local tool, handle, large = pair("Tool") tool.Parent = workspace
            pv(tool, {23.7028, 3019.7136, 39.7136, 0.7854, 0, 0.1745}, {20, 3020, 40, 0, 0.5236, 0},
                {24.9456, 3020, 40.5826, 0, 0.5236, 0}, box, "tool.before")
            tool:PivotTo(T)
            pv(tool, t, t, moved, box, "tool.after")
            cframe_is(handle.CFrame, t, "tool.after handle")
            cframe_is(large.CFrame, {-24.8038, 3040, -33, 0.7854, 0.5236, 0.1745}, "tool.after large")
            large.CFrame = large.CFrame * CFrame.new(5, 0, 0)
            pv(tool, t, t, {-23.14, 3040.614, -32.9334, 0, 1.0472, 0}, Vector3.new(12.9407, 6.105, 9.9484),
                "tool.afterPartMoved")
            z = 10 local set = pair("Tool") set.Parent = workspace
            set.WorldPivot = at(3) * R3
            pv(set, {23, 3020, 50, 0, 0, 0.3491}, {20, 3020, 50, 0, 0.5236, 0},
                {24.9456, 3020, 50.5826, 0, 0.5236, 0}, box, "toolSet.before")
            set:PivotTo(T)
            pv(set, t, t, moved, box, "toolSet.after")
            z = 20 local m, small = pair("Model") m.PrimaryPart = small m.Parent = workspace
            pv(m, {24.9456, 3020, 60.5826, 0, 0.5236, 0}, {20, 3020, 60, 0, 0.5236, 0},
                {24.9456, 3020, 60.5826, 0, 0.5236, 0}, box, "pp.before")
            m:PivotTo(T)
            pv(m, t, t, moved, box, "pp.after")
            z = 30 local m2, small2 = pair("Model") m2.PrimaryPart = small2 m2.Parent = workspace
            m2.WorldPivot = at(3) * R3
            pv(m2, {23, 3020, 70, 0, 0, 0.3491}, {20, 3020, 70, 0, 0.5236, 0},
                {24.9456, 3020, 70.5826, 0, 0.5236, 0}, box, "ppSet.before")
            m2:PivotTo(T)
            pv(m2, t, t, moved, box, "ppSet.after")
            z = 40 local m3, _, large3 = pair("Model") m3.Parent = workspace
            local cube = Vector3.new(8.6653, 4, 4)
            local derived = {23.7028, 3019.7136, 79.7136, 0.7854, 0, 0.1745}
            pv(m3, derived, derived, derived, cube, "auto.before")
            m3:PivotTo(T)
            pv(m3, t, t, t, cube, "auto.after")
            large3.CFrame = large3.CFrame * CFrame.new(5, 0, 0)
            pv(m3, t, t, {-28.7498, 3040, -32.1649, 0, 1.0472, 0}, Vector3.new(13.6653, 4, 4), "auto.afterPartMoved")
            -- the widest part inside a nested Model turns the outer pivot, whatever
            -- WorldPivot the inner model holds
            for i, inner_pivot in {false, true} do
                z = 40 + 10 * i
                local outer = Instance.new("Model")
                part(Vector3.new(1, 1, 1), at(0) * R1, "Small", outer)
                local inner = Instance.new("Model") inner.Parent = outer
                part(Vector3.new(4, 4, 4), at(6) * R2, "Large", inner)
                if inner_pivot then inner.WorldPivot = at(6) * R3 end
                outer.Parent = workspace
                local want = {23.7028, 3019.7136, 79.7136 + 10 * i, 0.7854, 0, 0.1745}
                pv(outer, want, want, want, cube, "nested" .. i)
            end
        "#)?;
    }
    Ok(())
}

/// Another player's character steps on this client although this client does
/// not own it. An AlignOrientation on any other player's HumanoidRootPart
/// reads Active true, and a rope from a part of the script's own to one reads
/// true while an AlignOrientation on that part reads false, since the part's
/// mechanism takes in a body this client does not own. A free assembly that
/// another client owns outside any character still reads false. Read on a
/// real 0.751 client in Work at a Pizza Place, 23 Dec 2026, on four other
/// players' characters (the review's otherAO, ropeToOther and R rows) and on
/// parked cars that other clients simulate.
#[test]
fn constraints_on_other_players_characters_are_active() -> mlua::Result<()> {
    let mut nodes = base_nodes();
    let owned = |peer: u64, z: f64| json!({"Anchored":false,"NetworkOwnerV3":peer,
        "CFrame":at(0., 20., z),"Size":{"$vector3":[2,2,2]}});
    nodes.push(node("plrs", "Players", "game", json!({"LocalPlayer":{"$ref":"me"}})));
    nodes.push(node("me", "Player", "plrs", json!({"Character":{"$ref":"myChar"}})));
    nodes.push(node("them", "Player", "plrs", json!({"Character":{"$ref":"theirChar"}})));
    nodes.push(node("myChar", "Model", "ws", json!({})));
    nodes.push(node("myRoot", "Part", "myChar", owned(LOCAL_PEER, 0.)));
    nodes.push(node("theirChar", "Model", "ws", json!({})));
    nodes.push(node("theirRoot", "Part", "theirChar", owned(OTHER_PEER, 10.)));
    nodes.push(node("theirCar", "Part", "ws", owned(OTHER_PEER, 20.)));
    for node in nodes.iter_mut() {
        if matches!(node["id"].as_str(), Some("myRoot" | "theirRoot")) {
            node["name"] = json!("HumanoidRootPart");
        }
    }
    for world in worlds_with(&nodes, &[("Players", "plrs")]) {
        run(&world, r#"
            local Players = game:GetService("Players")
            assert(Players.LocalPlayer and Players.LocalPlayer.Name == "me", "local player")
            local function att(p) local a = Instance.new("Attachment") a.Parent = p return a end
            local function con(class, a0, a1, props)
                local c = Instance.new(class) c.Attachment0 = a0 c.Attachment1 = a1
                for k, v in props or {} do c[k] = v end
                c.Parent = a0.Parent
                return c
            end
            local function probe(p) return con("AlignOrientation", att(p), nil, {Mode = Enum.OrientationAlignmentMode.OneAttachment}) end
            local function row(name, want, ...)
                local got = ""
                for _, c in {...} do got ..= (c.Active and "t" or "f") end
                assert(got == want, name .. " " .. got .. " ~= " .. want)
            end
            local theirRoot = Players.them.Character.HumanoidRootPart
            local myRoot = Players.me.Character.HumanoidRootPart
            local n = 0
            local function free() n += 1 local p = part(Vector3.new(1, 1, 1), CFrame.new(n * 3, 40, 0), "Q" .. n, workspace) p.Anchored = false return p end
            row("otherAO", "t", probe(theirRoot))
            row("mine", "t", probe(myRoot))
            row("theirCar", "f", probe(workspace.theirCar))
            local q1 = free()
            row("ropeToOther", "tf", con("RopeConstraint", att(q1), att(theirRoot)), probe(q1))
            local q2 = free()
            row("ropeToMine", "tt", con("RopeConstraint", att(q2), att(myRoot)), probe(q2))
            local q3 = free()
            row("ropeToTheirCar", "ff", con("RopeConstraint", att(q3), att(workspace.theirCar)), probe(q3))
        "#)?;
    }
    Ok(())
}
