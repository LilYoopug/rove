use super::{World, WorldRef};
use crate::rust_host::signals;
use crate::rust_host::{install_bindings, scheduler};
use mlua::{Lua, MultiValue, Result, Value};
use serde_json::json;
use std::time::{Duration, Instant};
use std::{cell::RefCell, rc::Rc};

fn setup() -> Result<(Lua, WorldRef, scheduler::SchedulerRef)> {
    let lua = Lua::new();
    let world = Rc::new(RefCell::new(
        World::from_snapshot(
            &json!({
                "version":1,"sequence":1,"services":{"Workspace":"ws","RunService":"run"},
                "nodes":[
                    {"id":"game","class_name":"DataModel","name":"game"},
                    {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
                    {"id":"run","class_name":"RunService","name":"RunService","parent":"game","server_owned":true}
                ]
            }),
            None,
        )
        .unwrap(),
    ));
    let queue = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &queue)?;
    install_bindings(&lua, &world)?;
    lua.load(
        "cs = game:GetService('CollectionService'); folder = Instance.new('Folder',workspace)",
    )
    .exec()?;
    Ok((lua, world, queue))
}

fn drain(lua: &Lua, queue: &scheduler::SchedulerRef) {
    let report = scheduler::step(lua, queue, Instant::now(), Duration::from_secs(1));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

#[test]
fn membership_and_reverse_lookup_are_live_and_scoped() -> Result<()> {
    let (lua, _world, _queue) = setup()?;
    lua.load(
        r#"
        local a, b = Instance.new("Part",folder), Instance.new("Part",workspace)
        a:AddTag("Quest")
        b:AddTag("Quest")
        local all = cs:CreateCollection("BasePart.Quest")
        local localOnly = cs:CreateCollection("Part.Quest[$Score>=3]", folder)
        assert(typeof(all) == "Collection")
        assert(all.Query == "BasePart.Quest" and all.Root == workspace and localOnly.Root == folder)
        assert(all.Enabled and all:GetCount() == 2 and localOnly:GetCount() == 0)
        assert(cs:GetCollections(a)[1] == all and #cs:GetCollections(b) == 1)
        a:SetAttribute("Score", 4)
        assert(localOnly:GetCount() == 1 and table.find(cs:GetCollections(a),localOnly))
        local seen = {}
        function localOnly.OnAdded(p) table.insert(seen,"+" .. p.Name) end
        function localOnly.OnRemoved(p) table.insert(seen,"-" .. p.Name) end
        assert(#seen == 1 and seen[1] == "+Part")
        a:RemoveTag("Quest")
        assert(localOnly:GetCount() == 0 and all:GetCount() == 1 and #cs:GetCollections(a) == 0)
        b:SetAttribute("Score", 6)
        b.Name = "Second"
        b.Parent = folder
        b:SetAttribute("Score", 6)
        assert(#seen == 3 and seen[2] == "-Part" and seen[3] == "+Second",
            table.concat(seen,",") .. ":" .. tostring(localOnly:GetCount()) .. ":" .. #folder:QueryDescendants(localOnly.Query))
        localOnly.Enabled = false
        localOnly.Enabled = false
        assert(localOnly:GetCount()==0 and #seen == 4 and #cs:GetCollections(b) == 1)
        localOnly.Enabled = true
        assert(localOnly:GetCount()==1 and #seen == 5)
        localOnly:Destroy()
        localOnly:Destroy()
        assert(#seen == 6 and #cs:GetCollections(b) == 1)
        assert(not pcall(function() localOnly:ForEach(function() end) end))
        folder:Destroy()
        assert(all:GetCount() == 0 and #cs:GetCollections(b) == 0)
    "#,
    )
    .exec()
}

#[test]
fn callbacks_can_read_and_update_the_joining_instance() -> Result<()> {
    let (lua, _world, queue) = setup()?;
    lua.load(
        r#"
        local entered, exited = 0, 0
        local c = cs:CreateCollection("Part#Ready[Anchored=true]", folder)
        function c.OnAdded(p)
            assert(p.Name == "Ready" and p.Anchored and p.Parent == folder)
            entered += 1
            p.Transparency = 0.5
            p.Name = "Done"
        end
        function c.OnRemoved(p)
            assert(p.Name == "Done" and p.Transparency == 0.5)
            exited += 1
        end
        local part = Instance.new("Part")
        part.Name, part.Anchored = "Ready",true
        part.Parent = folder
        assert(entered == 1 and exited == 1 and c:GetCount() == 0)
        part.Name = "Ready"
        assert(entered == 2 and exited == 2 and c:GetCount() == 0)
        part.Anchored = false
        part.Name = "Ready"
        part.Anchored = true
        assert(entered == 3 and exited == 3 and c:GetCount() == 0)
    "#,
    )
    .exec()?;
    drain(&lua, &queue);
    Ok(())
}

#[test]
fn collection_callbacks_never_observe_partial_or_stale_joins() -> Result<()> {
    let (lua, _world, queue) = setup()?;
    lua.load(
        r#"
        local group = Instance.new("Model")
        local a = Instance.new("Part", group)
        local b = Instance.new("Part", group)
        local c = cs:CreateCollection("Model > Part", folder)
        local added, removed, partial, stale = 0, 0, false, false
        function c.OnAdded(p)
            partial = partial or c:GetCount() ~= added or table.find(cs:GetCollections(p),c) ~= nil
            stale = stale or p.Parent ~= group
            added += 1
            local other = p == a and b or a
            other.Parent = workspace
        end
        function c.OnRemoved() removed += 1 end
        group.Parent = folder
        assert(not partial, "OnAdded observed itself before finishing")
        assert(not stale, "OnAdded called after a sibling left")
        assert(added == 1 and removed == 0 and c:GetCount() == 1)
        c:Destroy()
        assert(removed == 1)
    "#,
    )
    .exec()?;
    drain(&lua, &queue);
    Ok(())
}

#[test]
fn callback_loops_are_isolated_from_other_collections_and_world_edits() -> Result<()> {
    let (lua, _world, queue) = setup()?;
    lua.load(
        r#"
        local looping = cs:CreateCollection("Part#Loop", folder)
        local healthy = cs:CreateCollection("Part", folder)
        function looping.OnAdded(p) p.Name = "Other" end
        function looping.OnRemoved(p) p.Name = "Loop" end
        local item = Instance.new("Part", folder)
        item.Name = "Loop"
        assert(not looping.Enabled and healthy:GetCount() == 1)
        item.Name = "Done"
        assert(#cs:GetCollections(item) == 1 and cs:GetCollections(item)[1] == healthy)
    "#,
    )
    .exec()?;
    drain(&lua, &queue);
    Ok(())
}

#[test]
fn collection_can_reenable_itself_from_a_removal_callback() -> Result<()> {
    let (lua, _world, queue) = setup()?;
    lua.load(
        r#"
        for _ = 1, 3 do Instance.new("Part", folder) end
        local c = cs:CreateCollection("Part", folder)
        local removed, added = 0, 0
        function c.OnAdded() added += 1 end
        function c.OnRemoved()
            removed += 1
            if removed == 1 then c.Enabled = true end
        end
        c.Enabled = false
        assert(c.Enabled and c:GetCount() == 3, "lost members during re-enable")
        assert(added == 6 and removed == 3, "missed transition")
        c:Destroy()
        assert(removed == 6)
    "#,
    )
    .exec()?;
    drain(&lua, &queue);
    Ok(())
}

#[test]
fn a_disabled_collection_does_not_leave_partially_bound_members_on_reentry() -> Result<()> {
    let (lua, world, queue) = setup()?;
    lua.load(
        r#"
        c = cs:CreateCollection("Part", folder)
        entered, exited, beats = 0, 0, 0
        function c.OnAdded(p)
            entered += 1
            if entered == 1 then c.Enabled = false end
        end
        function c.OnRemoved() exited += 1 end
        function c.OnHeartbeat() beats += 1 end
        local p = Instance.new("Part", folder)
        assert(not c.Enabled and c:GetCount() == 0 and entered == 1 and exited == 1)
        c.Enabled = true
        assert(c:GetCount() == 1 and entered == 2)
    "#,
    )
    .exec()?;
    signals::fire(
        &lua,
        &world,
        "run",
        "Heartbeat",
        MultiValue::from_vec(vec![Value::Number(0.1)]),
    )?;
    drain(&lua, &queue);
    lua.load("assert(beats == 1)").exec()
}

#[test]
fn radius_queries_handle_stacked_targets_and_weld_motion() -> Result<()> {
    let (lua, _world, _queue) = setup()?;
    lua.load(r#"
        local root=Instance.new("Part",folder)
        local beacon=Instance.new("Part",folder)
        beacon.Name="Beacon"
        root.CFrame=CFrame.new(0,-8,0)
        beacon.CFrame=CFrame.new(0,-4,0)
        local weld=Instance.new("WeldConstraint",root)
        weld.Part0=root; weld.Part1=beacon
        local target=Instance.new("Part",folder)
        target.Name="Target"
        target.CFrame=CFrame.new(0,0,0)
        local q="Part#Target:in-radius(1,#Beacon)"
        local nearby=cs:CreateCollection(q,folder)
        local events=""
        function nearby.OnAdded() events ..= "+" end
        function nearby.OnRemoved() events ..= "-" end
        root.CFrame=CFrame.new(0,-5,0)
        assert(beacon.Position.Y==-1 and events=="+","weld in")
        root.CFrame=CFrame.new(0,-8,0)
        assert(beacon.Position.Y==-4 and events=="+-","weld out")
        nearby:Destroy()
        for i=1,1500 do
            local b=Instance.new("Part",folder)
            b.Name="Beacon"
            b.CFrame=CFrame.new(0,i*4,0)
            local t=Instance.new("Part",folder)
            t.Name="Target"
            t.CFrame=CFrame.new(0,i*4+2,0)
        end
        assert(#folder:QueryDescendants(q)==0)
        local live=cs:CreateCollection(q,folder)
        target.CFrame=CFrame.new(0,6001,0)
        assert(live:GetCount()==1 and folder:QueryDescendants(q)[1]==target)
    "#).exec()
}

#[test]
fn radius_motion_callbacks_and_disabled_frame_delivery() -> Result<()> {
    let (lua, world, queue) = setup()?;
    lua.load(
        r#"
        local anchor = Instance.new("Part",folder)
        anchor.Name = "Beacon"
        anchor.CFrame = CFrame.new(0, 0, 0)
        part = Instance.new("Part",folder)
        part.Name = "Mover"
        part.CFrame = CFrame.new(0, 0, 25)
        nearby = cs:CreateCollection("Part#Mover:in-radius(8,#Beacon)",folder)
        local hits = {}
        function nearby.OnAdded(obj) table.insert(hits, "in") end
        function nearby.OnRemoved(obj) table.insert(hits, "out") end
        part.Position = Vector3.new(0,0,5)
        assert(#hits==1 and hits[1]=="in", "Position")
        anchor.CFrame = CFrame.new(0,0,-10)
        assert(#hits==2 and hits[2]=="out", "CFrame")
        anchor.CFrame = CFrame.new()
        ticks = 0
        function nearby.OnHeartbeat() ticks += 1 end
    "#,
    )
    .exec()?;
    signals::fire(
        &lua,
        &world,
        "run",
        "Heartbeat",
        MultiValue::from_vec(vec![Value::Number(0.25)]),
    )?;
    lua.load("nearby.Enabled=false; nearby.Enabled=true")
        .exec()?;
    drain(&lua, &queue);
    lua.load("assert(ticks==0, 'pending heartbeat survived')")
        .exec()
}

#[test]
fn received_updates_subtree_moves_and_legacy_collection_lookup() -> Result<()> {
    let (lua, world, queue) = setup()?;
    lua.load(
        r#"
        local item=Instance.new("Configuration",folder)
        local unparented=Instance.new("Configuration")
        assert(#cs:GetCollection("Configuration")==1 and cs:GetCollection("Configuration")[1]==item)
        item:Destroy()
        assert(#cs:GetCollection("Configuration")==0)
        local model = Instance.new("Model")
        local p = Instance.new("Part",model)
        local byClass=cs:CreateCollection("BasePart", folder)
        assert(byClass:GetCount()==0)
        model.Parent=folder
        assert(byClass:GetCount()==1)
        model.Parent=nil
        assert(byClass:GetCount()==0)
        remote=cs:CreateCollection("Part#Reward")
        trace=""
        function remote.OnAdded(p) trace..="+" end
        function remote.OnRemoved(p) trace..="-" end
    "#,
    )
    .exec()?;
    let apply = |seq: u64, act: serde_json::Value| {
        super::apply_delta_with_lua(
            &lua,
            &world,
            &json!({"version":1,"delta":true,"sequence":seq,"actions":act}),
            None,
        )
    };
    apply(
        2,
        json!([{"sequence":2,"kind":"create","node":{"id":"coin","class_name":"Part","name":"Reward","parent":"ws"}}]),
    )?;
    assert!(apply(
        4,
        json!([
            {"sequence":3,"kind":"set","id":"coin","property":"Name","value":"Hidden"},
            {"sequence":4,"kind":"create","node":{"name":"Invalid"}}
        ])
    )
    .is_err());
    lua.load("assert(trace=='+' and remote:GetCount()==1)")
        .exec()?;
    apply(3, json!([{"sequence":3,"kind":"destroy","id":"coin"}]))?;
    drain(&lua, &queue);
    lua.load("assert(trace=='+-' and remote:GetCount()==0)")
        .exec()
}

#[test]
fn joint_selectors_follow_competing_welds_and_vehicle_hinges() -> Result<()> {
    let (lua, _world, _queue) = setup()?;
    lua.load(r#"
        local a,b=Instance.new("Part",folder),Instance.new("Part",folder)
        local x,y=Instance.new("WeldConstraint",folder),Instance.new("WeldConstraint",folder)
        x.Part0=a; x.Part1=b
        y.Part0=a; y.Part1=b
        local q="WeldConstraint[Active=true]"
        local active=cs:CreateCollection(q,folder)
        local function check()
            assert(x.Active~=y.Active,"redundant weld")
            local expected=x.Active and x or y
            assert(active:GetCount()==1,"live active count")
            assert(table.find(cs:GetCollections(expected),active),"wrong live weld")
            local found=folder:QueryDescendants(q)
            assert(#found==1 and found[1]==expected,"active weld")
        end
        check()
        local first=x.Active and x or y
        first.Enabled=false
        check()
        assert(not first.Active)
        local seat=Instance.new("VehicleSeat",folder)
        local hinges="VehicleSeat[AreHingesDetected>0]"
        local seats=cs:CreateCollection(hinges,folder)
        local hinge=Instance.new("Rotate",folder)
        hinge.Part0=seat; hinge.Part1=b
        assert(seat.AreHingesDetected==1,"hinge")
        assert(seats:GetCount()==1 and #folder:QueryDescendants(hinges)==1)
        hinge.Part1=nil
        assert(seat.AreHingesDetected==0 and seats:GetCount()==0)
        local button=Instance.new("TextButton",folder)
        button.Active=true
        assert(folder:QueryDescendants("TextButton[Active=true]")[1]==button)
    "#).exec()
}

#[test]
fn mass_selectors_follow_welded_members_and_anchor_changes() -> Result<()> {
    let (lua, _world, _queue) = setup()?;
    lua.load(r#"
        local a=Instance.new("Part",folder)
        a.Name="Root"
        a.Size=Vector3.one
        local b=Instance.new("Part",folder)
        b.Size=Vector3.one
        local weld=Instance.new("WeldConstraint",folder)
        weld.Part0=a; weld.Part1=b
        local heavy=cs:CreateCollection("Part#Root[AssemblyMass>10]",folder)
        local large=cs:CreateCollection("Part[Mass>10]",folder)
        local events=""
        function heavy.OnAdded(p) assert(p==a); events ..= "+" end
        function heavy.OnRemoved(p) assert(p==a); events ..= "-" end
        local function check(n,m)
            assert((a.AssemblyMass>10)==(n==1))
            assert(heavy:GetCount()==n,"live assembly")
            assert(large:GetCount()==m,"live part")
            assert(#folder:QueryDescendants("Part#Root[AssemblyMass>10]")==n,"assembly")
            assert(#folder:QueryDescendants("Part[Mass>10]")==m,"part")
        end
        check(0,0)
        b.Size=Vector3.one*4
        check(1,1)
        weld.Enabled=false
        assert(events=="+-",events)
        check(0,1)
        weld.Enabled=true
        assert(events=="+-+",events)
        check(1,1)
        weld.Part1=nil
        check(0,1)
        weld.Part1=b
        check(1,1)
        b.Size=Vector3.one
        check(0,0)
        b.Anchored=true
        check(1,0)
        b.Anchored=false
        check(0,0)
    "#).exec()
}

#[test]
fn nested_selectors_only_rescan_for_inputs_they_read() -> Result<()> {
    let (lua, world, _queue) = setup()?;
    lua.load(r#"
        group=Instance.new("Model",folder)
        p=Instance.new("Part",group)
        p.Name="Mover"
        beacon=Instance.new("Part",folder)
        beacon.Name="Beacon"
        children=cs:CreateCollection("Model > Part#Mover",folder)
        tagged=cs:CreateCollection("Model > Part:not(.Hidden)",folder)
        nearby=cs:CreateCollection("Part#Mover:in-radius(8,#Beacon)",folder)
        visible=cs:CreateCollection("Model > Part:not([Transparency>=0.5])",folder)
        for i=1,20 do
            p.Transparency=i/20
            assert(visible:GetCount()==(if i<10 then 1 else 0))
        end
        assert(children:GetCount()==1 and tagged:GetCount()==1 and nearby:GetCount()==1)
    "#).exec()?;
    let counts = || super::live_collections::scan_counts(&lua, &world);
    assert_eq!(&counts()[..3], &[1, 1, 1]);
    lua.load(r#"
        p.Position=Vector3.new(20,0,0)
        assert(nearby:GetCount()==0)
        p:AddTag("Hidden")
        assert(tagged:GetCount()==0)
        assert(children:GetCount()==1)
    "#).exec()?;
    assert_eq!(counts()[0], 1);
    lua.load(r#"
        p.Name="Other"
        assert(children:GetCount()==0)
        p.Name="Mover"
        assert(children:GetCount()==1)
        group.Parent=workspace
        assert(children:GetCount()==0)
    "#).exec()
}

#[test]
fn simple_selectors_track_many_leaf_edits_without_rescanning() -> Result<()> {
    let (lua, world, _queue) = setup()?;
    lua.load(
        r#"
        local scope=Instance.new("Model",folder)
        local q=cs:CreateCollection("BasePart.Beacon[$Index>0]",folder)
        local alive=cs:CreateCollection("BasePart.Beacon:not([$Dead])",folder)
        for i=1,256 do
            local p=Instance.new("Part",scope)
            p.Name="Item"..i
            p:AddTag("Beacon")
            p:SetAttribute("Index", i)
            assert(q:GetCount()==i)
            assert(alive:GetCount()==i)
            p:SetAttribute("Dead", true)
            assert(alive:GetCount()==i-1)
            p:SetAttribute("Dead", nil)
            assert(alive:GetCount()==i)
        end
        scope.Parent=workspace
        assert(q:GetCount()==0)
        scope.Parent=folder
        assert(q:GetCount()==256)
        scope:Destroy()
        assert(q:GetCount()==0)
    "#,
    )
    .exec()?;
    assert_eq!(
        super::live_collections::scan_counts(&lua, &world),
        vec![1, 1]
    );
    Ok(())
}

#[test]
fn snapshots_lifetime_and_validation() -> Result<()> {
    let (lua, _world, _queue) = setup()?;
    lua.load(
        r#"
        a = Instance.new("Part",folder)
        do
            local c = cs:CreateCollection("Part",folder)
            seen = 0
            function c.OnAdded(item) seen += 1 end
        end
    "#,
    )
    .exec()?;
    lua.gc_collect()?;
    lua.load(
        r#"
        local c = cs:GetCollections(a)[1]
        assert(c and c:GetCount() == 1 and seen == 1)
        assert(not pcall(function() c.OnAdded=function() end end))
        assert(not pcall(function() c.Enabled = "no" end))
        assert(not pcall(function() c.Root = workspace end))
        assert(not pcall(function() c.Query = "Model" end))
        assert(not pcall(function() c.OnTuched = function() end end))
        assert(not pcall(function() c.OnPropertyChanged.NotARealProperty = function() end end))
        assert(not pcall(function() c.OnRemoved = true end))
        assert(not pcall(function() c:ForEach(function() coroutine.yield() end) end))
        assert(not pcall(function() cs:CreateCollection("Part >") end))
        local b = Instance.new("Part",folder)
        local n = 0
        c:ForEach(function(p)
            assert(p == a or p == b)
            n += 1
            p:Destroy()
            Instance.new("Part",folder)
        end)
        assert(n == 2 and seen == 4 and c:GetCount() == 2)
        local removed = 0
        function c.OnRemoved() removed += 1 end
        folder:Destroy()
        assert(removed == 2 and c:GetCount() == 0)
    "#,
    )
    .exec()
}

#[test]
fn member_signals_and_frame_callbacks_skip_departed_members() -> Result<()> {
    let (lua, world, queue) = setup()?;
    lua.load(
        r#"
        a = Instance.new("Part", folder)
        b = Instance.new("Folder", folder)
        c = cs:CreateCollection("Part, Folder",folder)
        events = {}
        function c.OnPropertyChanged.Transparency(p)
            table.insert(events, p == a and "prop" or "wrong")
        end
        function c.OnAttributeChanged.State(p)
            table.insert(events, p == a and "attr" or "wrong")
        end
        function c.OnChildAdded(p, child)
            table.insert(events, p == a and child.Name or "wrong")
        end
        ticks = {}
        local original = game:GetService("RunService")
        function c.OnHeartbeat(p,dt) ticks[p] = (ticks[p] or 0)+dt end
        assert(original == game:GetService("RunService"), "collection replaced RunService")
        a.Transparency = 0.25
        a:SetAttribute("State",5)
        Instance.new("StringValue", a).Name = "Payload"
    "#,
    )
    .exec()?;
    signals::fire(
        &lua,
        &world,
        "run",
        "Heartbeat",
        MultiValue::from_vec(vec![Value::Number(0.25)]),
    )?;
    drain(&lua, &queue);
    lua.load(r#"
        assert(#events == 3 and table.find(events,"attr") and table.find(events,"prop") and table.find(events,"Payload"))
        assert(ticks[a] == 0.25 and ticks[b] == 0.25, tostring(ticks[a])..":"..tostring(ticks[b]))
        a.Transparency = 0.5
        a:SetAttribute("State",6)
        a.Parent = workspace
        assert(c:GetCount() == 1)
        a.Parent = folder
        a:SetAttribute("State",7)
        b:Destroy()
    "#).exec()?;
    signals::fire(
        &lua,
        &world,
        "run",
        "Heartbeat",
        MultiValue::from_vec(vec![Value::Number(0.5)]),
    )?;
    drain(&lua, &queue);
    lua.load(
        r#"
        assert(#events == 4 and events[4] == "attr", table.concat(events,","))
        assert(ticks[a] == 0.75 and ticks[b] == 0.25)
        c.Enabled = false
        a.Transparency = 1
        c:Destroy()
    "#,
    )
    .exec()?;
    signals::fire(
        &lua,
        &world,
        "run",
        "Heartbeat",
        MultiValue::from_vec(vec![Value::Number(1.)]),
    )?;
    drain(&lua, &queue);
    lua.load("assert(#events == 4 and ticks[a] == 0.75)").exec()
}

// Relational queries (ancestry steps, :has) recheck only the branch a write
// touches, and give exactly what a fresh QueryDescendants gives.
#[test]
fn relational_selectors_track_edits_without_rescanning() -> Result<()> {
    let (lua, world, _queue) = setup()?;
    lua.load(
        r##"
        enemies=Instance.new("Folder",folder) enemies.Name="Enemies"
        qs={
            cs:CreateCollection("#Enemies > Model > Part",folder),
            cs:CreateCollection("Model:has(Humanoid)",folder),
            cs:CreateCollection("Model >> Part.Hit[$Hp>0]",folder),
            cs:CreateCollection("Part:not(Model > Part)",folder),
            cs:CreateCollection("Model:has(> Part[Transparency<0.5])",folder),
        }
        local function check(where)
            for i,q in qs do
                local want = folder:QueryDescendants(q.Query)
                assert(q:GetCount()==#want, where..": "..q.Query.." has "..q:GetCount().." want "..#want)
                local set={} for _,x in want do set[x]=true end
                q:ForEach(function(x) assert(set[x], where..": stray member "..x:GetFullName()) end)
            end
        end
        check("start")
        for i=1,40 do
            local m=Instance.new("Model",enemies) m.Name="E"..i
            local p=Instance.new("Part",m) p:AddTag("Hit") p:SetAttribute("Hp",i%3)
            check("create "..i)
            if i%2==0 then Instance.new("Humanoid",m) end
            check("humanoid "..i)
            p.Transparency=(i%4)/4
            check("transparency "..i)
            if i%5==0 then m.Parent=folder end
            check("move "..i)
            if i%7==0 then p.Parent=folder end
            check("leaf move "..i)
            if i%6==0 then m:Destroy() end
            check("destroy "..i)
            if i%9==0 then enemies.Name="Other" check("rename "..i) enemies.Name="Enemies" end
            check("rename back "..i)
        end
        for _,m in enemies:GetChildren() do
            local h=m:FindFirstChildOfClass("Humanoid") if h then h:Destroy() end
        end
        check("humanoids gone")
    "##,
    )
    .exec()?;
    // Each collection scanned the world once, when it was created.
    assert_eq!(super::live_collections::scan_counts(&lua, &world), vec![1; 5]);
    Ok(())
}

// The incremental path gives the same events in the same order as a full
// scan. [Mass<0] never matches a part but forces the full-scan path.
#[test]
fn relational_events_keep_full_scan_order() -> Result<()> {
    let (lua, world, _queue) = setup()?;
    lua.load(
        r##"
        local function log(q, out)
            function q.OnAdded(x) table.insert(out, "+"..x.Name) end
            function q.OnRemoved(x) table.insert(out, "-"..x.Name) end
        end
        fast, slow = {}, {}
        log(cs:CreateCollection("Model >> Part, Model:has(Part)",folder), fast)
        log(cs:CreateCollection("Model >> Part, Model:has(Part), Part[Mass<0]",folder), slow)
        local function same(where)
            assert(table.concat(fast,",")==table.concat(slow,","), where..": "..table.concat(fast,",").." vs "..table.concat(slow,","))
        end
        local root=Instance.new("Model") root.Name="R"
        for i=1,3 do
            local m=Instance.new("Model",root) m.Name="M"..i
            for j=1,3 do local p=Instance.new("Part",m) p.Name="P"..i..j end
            local deep=Instance.new("Folder",m) local p=Instance.new("Part",deep) p.Name="D"..i
        end
        root.Parent=folder
        same("subtree arrives")
        assert(#fast==16, table.concat(fast,","))
        assert(fast[1]=="+R" and fast[2]=="+M1" and fast[3]=="+P11", table.concat(fast,","))
        root.M2.Parent=workspace
        same("branch leaves")
        root.M1.P11:Destroy()
        same("leaf destroyed")
        root.Parent=nil
        same("all leave")
    "##,
    )
    .exec()?;
    let counts = super::live_collections::scan_counts(&lua, &world);
    assert_eq!(counts[0], 1, "{counts:?}");
    assert!(counts[1] > 1, "{counts:?}");
    Ok(())
}

// A write is seen by the next read, and many writes in one script step cost
// one branch each, not one scan of the world each.
#[test]
fn many_writes_cost_their_branch_not_the_world() -> Result<()> {
    let (lua, world, _queue) = setup()?;
    let nodes: usize = std::env::var("ROVE_COLLECTION_BENCH_NODES").ok().and_then(|v| v.parse().ok()).unwrap_or(20_000);
    let writes: usize = std::env::var("ROVE_COLLECTION_BENCH_WRITES").ok().and_then(|v| v.parse().ok()).unwrap_or(2_000);
    lua.globals().set("NODES", nodes)?;
    lua.globals().set("WRITES", writes)?;
    lua.load(
        r##"
        enemies=Instance.new("Folder",folder) enemies.Name="Enemies"
        parts={}
        local n=0
        while n<NODES do
            local m=Instance.new("Model",enemies)
            for j=1,9 do parts[#parts+1]=Instance.new("Part",m) end
            Instance.new("Humanoid",m)
            n+=11
        end
        q=cs:CreateCollection("#Enemies > Model > Part[Transparency<0.5]",folder)
        h=cs:CreateCollection("Model:has(Humanoid)",folder)
        assert(q:GetCount()==#parts)
    "##,
    )
    .exec()?;
    let started = Instant::now();
    lua.load(
        r##"
        for i=1,WRITES do
            local p=parts[(i*7919)%#parts+1]
            p.Transparency = if p.Transparency<0.5 then 1 else 0
            p:SetAttribute("N", i)
        end
        -- A read right after a write sees it.
        local p=parts[1]
        local before=q:GetCount()
        p.Transparency = if p.Transparency<0.5 then 1 else 0
        assert(q:GetCount()==before+(if p.Transparency<0.5 then 1 else -1))
        assert(q:GetCount()==#folder:QueryDescendants(q.Query))
    "##,
    )
    .exec()?;
    let took = started.elapsed();
    eprintln!("collections bench: {nodes} nodes, {writes} writes x2: {took:?}");
    assert_eq!(super::live_collections::scan_counts(&lua, &world), vec![1, 1]);
    Ok(())
}

// Auto-localization style queries (an ancestor step reads a property): a
// write to a container rechecks its branch only when it changes what that
// step reads, so tweening a big frame costs one node per write.
#[test]
fn ancestor_steps_recheck_a_branch_only_when_what_they_read_changes() -> Result<()> {
    let (lua, world, _queue) = setup()?;
    lua.load(
        r##"
        gui=Instance.new("ScreenGui",folder)
        frame=Instance.new("Frame",gui)
        for i=1,200 do local f=Instance.new("Frame",frame) Instance.new("TextLabel",f) Instance.new("TextButton",f) end
        q=cs:CreateCollection("TextLabel:not([AutoLocalize = false], [AutoLocalize = false]:not(.Overridden) >> TextLabel), TextButton:not([AutoLocalize = false], [AutoLocalize = false]:not(.Overridden) >> TextButton)", gui)
        function check(where)
            local want = gui:QueryDescendants(q.Query)
            assert(q:GetCount()==#want, where..": has "..q:GetCount().." want "..#want)
            local set={} for _,x in want do set[x]=true end
            q:ForEach(function(x) assert(set[x], where..": stray "..x:GetFullName()) end)
        end
        check("start")
        assert(q:GetCount()==400)
        frame.Position=UDim2.new(0,1,0,0)
    "##,
    )
    .exec()?;
    let checks = || super::live_collections::check_counts(&lua, &world)[0];
    let before = checks();
    lua.load(r##"for i=2,500 do frame.Position=UDim2.new(0,i,0,0) end check("tween")"##).exec()?;
    assert!(checks() - before < 1000, "{} rechecks for 499 tween writes", checks() - before);
    lua.load(
        r##"
        frame.AutoLocalize=false check("off") assert(q:GetCount()==0)
        frame:AddTag("Overridden") check("overridden") assert(q:GetCount()==400)
        frame:RemoveTag("Overridden") check("not overridden")
        frame.AutoLocalize=true check("on") assert(q:GetCount()==400)
        local inner=frame:GetChildren()[3]
        inner.AutoLocalize=false check("inner off") assert(q:GetCount()==398)
        inner.Parent=gui check("inner moved")
        frame.AutoLocalize=false check("outer off")
        inner.Parent=frame check("inner back")
        inner.AutoLocalize=true frame.AutoLocalize=true check("all on") assert(q:GetCount()==400)
        inner.TextLabel.AutoLocalize=false check("leaf off") assert(q:GetCount()==399)
    "##,
    )
    .exec()?;
    assert_eq!(super::live_collections::scan_counts(&lua, &world), vec![1]);
    Ok(())
}

// Randomised check of the incremental path against a full scan: batches of
// replicated creates, moves (also out of the root and back), renames,
// property and attribute writes and destroys, each applied in one delta (one
// refresh). After every batch each collection must hold what a fresh
// QueryDescendants gives, and its OnAdded/OnRemoved log must equal that of a
// twin forced onto the full scan (", Part[Mass<0]" never matches).
#[test]
fn relational_collections_match_a_full_scan_under_random_batches() -> Result<()> {
    let (lua, world, queue) = setup()?;
    let apply = |seq: u64, actions: Vec<serde_json::Value>| {
        super::apply_delta_with_lua(&lua, &world, &json!({"version":1,"delta":true,"sequence":seq,"actions":actions}), None)
    };
    let classes = ["Model", "Folder", "Part", "Humanoid"];
    let names = ["A", "B", "C", "D"];
    let mut rng: u64 = std::env::var("ROVE_COLLECTION_FUZZ_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(0x9e37_79b9_7f4a_7c15);
    let mut next = move |n: u64| {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng % n
    };
    let rounds: usize = std::env::var("ROVE_COLLECTION_FUZZ_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(120);
    // parent of every live node of ours ("R" is the root, "ws" is outside it).
    let mut parent: std::collections::BTreeMap<String, String> = Default::default();
    let mut class: std::collections::HashMap<String, &str> = Default::default();
    let mut seq = 1u64;
    let mut actions = vec![json!({"sequence":2,"kind":"create","node":{"id":"R","class_name":"Folder","name":"R","parent":"ws"}})];
    seq += 1;
    for i in 0..40 {
        seq += 1;
        let id = format!("n{i}");
        let c = classes[next(3) as usize];
        let p = if i == 0 { "R".to_owned() } else if next(4) == 0 { "R".to_owned() } else { format!("n{}", next(i)) };
        let p = if class.get(&p).is_some_and(|c| *c == "Part" || *c == "Humanoid") { "R".to_owned() } else { p };
        actions.push(json!({"sequence":seq,"kind":"create","node":{"id":id,"class_name":c,"name":names[next(4) as usize],"parent":p,
            "attributes":{"K":id},"attributes_known":true,"properties":{"Transparency":0.0}}}));
        parent.insert(id.clone(), p);
        class.insert(id, c);
    }
    apply(seq, actions)?;
    lua.load(
        r##"
        R=workspace.R
        local queries={
            "Model >> Part[Transparency<0.5]",
            "Part:not([$Hp>0] >> Part)",
            "#A > Model > Part",
            "Model:has(Humanoid)",
            "Model:has(> Part[Transparency<0.5])",
            "Part:not([$Hp>0]:not(#B) >> Part)",
            "Model:has(Part[$Hp>0]):not(#C >> Model)",
            "Folder > Model >> Part:not(#A)",
            "Model:not(:has(Humanoid))",
            "[$Hp>0] >> [$Hp>0] >> Part",
            "Folder:has(Model > Humanoid) >> Part",
            "Model:not(#A > Model, Folder[$Hp>1] >> Model)",
            "Part, Model >> Humanoid:not(#D)",
        }
        pairs_={}
        local function key(x) local ok,k=pcall(function() return x:GetAttribute("K") end) return tostring(ok and k or "?") end
        for _,text in queries do
            local fast,slow={log={}},{log={}}
            fast.q=cs:CreateCollection(text,R)
            slow.q=cs:CreateCollection(text..", Part[Mass<0]",R)
            for _,t in {fast,slow} do
                function t.q.OnAdded(x) table.insert(t.log,"+"..key(x)) end
                function t.q.OnRemoved(x) table.insert(t.log,"-"..key(x)) end
            end
            table.insert(pairs_,{text=text,fast=fast,slow=slow})
        end
        function check(where)
            for _,p in pairs_ do
                local want=R:QueryDescendants(p.text)
                for _,t in {p.fast,p.slow} do
                    assert(t.q:GetCount()==#want, where..": "..t.q.Query.." has "..t.q:GetCount().." want "..#want)
                    local set={} for _,x in want do set[x]=true end
                    t.q:ForEach(function(x) assert(set[x], where..": stray "..key(x).." in "..t.q.Query) end)
                end
                local a,b=table.concat(p.fast.log,","),table.concat(p.slow.log,",")
                assert(a==b, where..": "..p.text.." events\n fast "..a.."\n slow "..b)
            end
        end
        check("start")
    "##,
    )
    .exec()?;
    let mut fresh = 40usize;
    let mut stats = [0usize; 6];
    for round in 0..rounds {
        let mut actions = Vec::new();
        for _ in 0..1 + next(5) {
            seq += 1;
            let ids: Vec<String> = parent.keys().cloned().collect();
            if ids.is_empty() {
                break;
            }
            let id = ids[next(ids.len() as u64) as usize].clone();
            match next(10) {
                0 | 1 => {
                    // Move: to R, to the world outside the root, or under a
                    // container that is not in id's own subtree.
                    let candidates: Vec<&String> = ids
                        .iter()
                        .filter(|p| {
                            matches!(class[p.as_str()], "Model" | "Folder") && {
                                // Not id itself nor one of its descendants.
                                let mut c = Some((*p).clone());
                                let mut inside = false;
                                while let Some(x) = c.take() {
                                    if x == id {
                                        inside = true;
                                        break;
                                    }
                                    c = parent.get(&x).cloned();
                                }
                                !inside
                            }
                        })
                        .collect();
                    let to = match next(6) {
                        0 => "R".to_owned(),
                        1 => "ws".to_owned(),
                        _ if !candidates.is_empty() => candidates[next(candidates.len() as u64) as usize].clone(),
                        _ => "R".to_owned(),
                    };
                    actions.push(json!({"sequence":seq,"kind":"set","id":id,"fields":{"Parent":to}}));
                    parent.insert(id, to);
                    stats[0] += 1;
                }
                2 => {
                    actions.push(json!({"sequence":seq,"kind":"set","id":id,"fields":{"Name":names[next(4) as usize]}}));
                    stats[1] += 1;
                }
                3 | 4 if class[id.as_str()] == "Part" => {
                    actions.push(json!({"sequence":seq,"kind":"set","id":id,"fields":{"Transparency":(next(4) as f64)/4.0}}));
                    stats[2] += 1;
                }
                3..=5 => {
                    actions.push(json!({"sequence":seq,"kind":"attribute","id":id,
                        "attribute_update":{"name":"Hp","known":true,"value":next(3)}}));
                    stats[3] += 1;
                }
                6 => {
                    // Destroy the node and its subtree.
                    let mut gone = vec![id.clone()];
                    let mut i = 0;
                    while i < gone.len() {
                        let p = gone[i].clone();
                        gone.extend(parent.iter().filter(|(_, v)| **v == p).map(|(k, _)| k.clone()));
                        i += 1;
                    }
                    for g in gone {
                        parent.remove(&g);
                    }
                    actions.push(json!({"sequence":seq,"kind":"destroy","id":id}));
                    stats[4] += 1;
                }
                _ => {
                    let new = format!("n{fresh}");
                    fresh += 1;
                    let c = classes[next(4) as usize];
                    let p = if matches!(class[id.as_str()], "Model" | "Folder") { id.clone() } else { "R".to_owned() };
                    actions.push(json!({"sequence":seq,"kind":"create","node":{"id":new,"class_name":c,
                        "name":names[next(4) as usize],"parent":p,"attributes":{"K":new},"attributes_known":true,"properties":{"Transparency":0.0}}}));
                    parent.insert(new.clone(), p);
                    class.insert(new, c);
                    stats[5] += 1;
                }
            }
        }
        if actions.is_empty() {
            break;
        }
        apply(seq, actions)?;
        drain(&lua, &queue);
        lua.load(format!("check('round {round}')")).exec()?;
    }
    eprintln!("collection fuzz: moves/renames/props/attrs/destroys/creates {stats:?}");
    // The fast twins (even slots) stay off the full scan, except the two
    // that need it: a :has() under :not() after a move, a :has() on an ancestor.
    let scans = super::live_collections::scan_counts(&lua, &world);
    for (i, n) in scans.iter().enumerate().step_by(2) {
        assert!(*n == 1 || i == 16 || i == 20, "{scans:?}");
    }
    Ok(())
}

