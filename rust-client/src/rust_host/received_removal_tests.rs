//! A replicated removal (the server's DeleteInstance) against a real 0.751
//! client (probes dwq, dwl and dw CHAR in Natural Disaster Survival and
//! Murder Mystery 2, 26-27 Dec 2026): the client takes the removed instance
//! out of the DataModel the way `Parent = nil` would. Only the removed root is
//! unparented; its descendants stay under it; Destroying never fires and
//! nothing is locked; everything connected to the tree stays connected (a
//! local rename resumes a Name waiter, moving a child out fires the root's
//! ChildRemoved). On a respawn the old character's AncestryChanged and Parent
//! signal come first, then CharacterRemoving. A tree no script can reach any
//! more is let go of; one a waiting thread still holds stays, as on the real
//! client (a waiter connected to a live instance is kept).

use super::{
    scheduler::{self, Scheduler, SchedulerRef},
    world::{self, World, WorldRef},
};
use mlua::Lua;
use serde_json::{json, Value as Json};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

const IMMEDIATE: i64 = 0;
const DEFERRED: i64 = 2;

/// K (Folder, in ReplicatedStorage, as in the probes) > X (Part) > {C
/// (Folder) > G (Folder), B (BindableEvent)}, all received, and the local
/// player's character CHR (HumanoidRootPart, Humanoid), in a place with
/// `behavior`.
fn runtime(behavior: i64) -> (Lua, WorldRef, SchedulerRef) {
    let snapshot = json!({"version":1,"sequence":3,"local_player":"player",
        "services":{"Players":"players","Workspace":"ws","ReplicatedStorage":"rs"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","server_owned":true,
         "properties":{"SignalBehavior":{"$enum":{"type":"SignalBehavior","value":behavior}}}},
        {"id":"rs","class_name":"ReplicatedStorage","name":"ReplicatedStorage","parent":"game","properties":{},"server_owned":true},
        {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{},"server_owned":true},
        {"id":"player","class_name":"Player","name":"Tester","parent":"players","server_owned":true,
         "properties":{"Character":{"$ref":"chr"}}},
        {"id":"chr","class_name":"Model","name":"Tester","parent":"ws","properties":{},"server_owned":true},
        {"id":"hrp","class_name":"Part","name":"HumanoidRootPart","parent":"chr","properties":{},"server_owned":true},
        {"id":"hum","class_name":"Humanoid","name":"Humanoid","parent":"chr","properties":{},"server_owned":true},
        {"id":"k","class_name":"Folder","name":"K","parent":"rs","properties":{},"server_owned":true},
        {"id":"x","class_name":"Part","name":"X","parent":"k","properties":{},"server_owned":true},
        {"id":"c","class_name":"Folder","name":"C","parent":"x","properties":{},"server_owned":true},
        {"id":"g","class_name":"Folder","name":"G","parent":"c","properties":{},"server_owned":true},
        {"id":"b","class_name":"BindableEvent","name":"B","parent":"x","properties":{},"server_owned":true}
    ]});
    let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &ctx).unwrap();
    lua.load(
        r#"
        log = {}
        threads = {}
        local function show(v)
            if typeof(v) == "Instance" then return v.Name end
            return tostring(v)
        end
        -- A thread that logs what each of its first `times` resumptions got.
        function W(tag, sig, times)
            threads[tag] = task.spawn(function()
                for i = 1, times or 1 do
                    local r = table.pack(sig:Wait())
                    local got = {}
                    for j = 1, r.n do got[j] = show(r[j]) end
                    table.insert(log, tag .. "(" .. table.concat(got, ",") .. ")")
                end
            end)
        end
        function took()
            local text = table.concat(log, " ")
            table.clear(log)
            return text
        end
        function statuses(tags)
            local out = {}
            for _, tag in tags do
                table.insert(out, tag .. "=" .. string.sub(coroutine.status(threads[tag]), 1, 1))
            end
            return table.concat(out, " ")
        end
    "#,
    )
    .exec()
    .unwrap();
    (lua, ctx, sched)
}

fn pump(lua: &Lua, sched: &SchedulerRef) {
    for _ in 0..3 {
        let report = scheduler::step(lua, sched, Instant::now(), Duration::from_millis(100));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
}

fn receive(lua: &Lua, ctx: &WorldRef, actions: Json) {
    let mut actions = actions.as_array().unwrap().clone();
    let first = ctx.borrow().sequence + 1;
    for (i, action) in actions.iter_mut().enumerate() {
        action["sequence"] = json!(first + i as u64);
    }
    let delta = json!({"version":1,"delta":true,"sequence":first + actions.len() as u64 - 1,"actions":actions});
    world::apply_delta_with_lua(lua, ctx, &delta, None).unwrap();
}

fn eval(lua: &Lua, chunk: &str) -> String {
    lua.load(chunk).eval::<String>().unwrap()
}

#[test]
fn a_replicated_removal_unparents_its_root_and_leaves_the_tree_whole_and_connected() {
    for behavior in [IMMEDIATE, DEFERRED] {
        let (lua, ctx, sched) = runtime(behavior);
        lua.load(
            r#"
            K = game:GetService("ReplicatedStorage").K
            X = K.X
            C, G, B = X.C, X.C.G, X.B
            for tag, sig in { xDe = X.Destroying, cDe = C.Destroying, bDe = B.Destroying,
                xPa = X:GetPropertyChangedSignal("Parent"), cPa = C:GetPropertyChangedSignal("Parent"),
                gPa = G:GetPropertyChangedSignal("Parent"), xAC = X.AncestryChanged, gAC = G.AncestryChanged,
                bAC = B.AncestryChanged, kCR = K.ChildRemoved, cCR = C.ChildRemoved,
                xNm = X:GetPropertyChangedSignal("Name"), cNm = C:GetPropertyChangedSignal("Name"),
                bEv = B.Event, xCh = X.Changed } do
                W(tag, sig)
            end
            W("cAC", C.AncestryChanged, 3)
            W("xCR", X.ChildRemoved, 2)
            W("dDR", game.DescendantRemoving)
        "#,
        )
        .exec()
        .unwrap();
        pump(&lua, &sched);
        assert_eq!(eval(&lua, "return took()"), "", "behavior {behavior}");
        receive(&lua, &ctx, json!([{"kind":"remove","id":"x"}]));
        pump(&lua, &sched);
        let got = eval(&lua, "return took()");
        // Parent = nil's events for X alone, in its order: DescendantRemoving
        // for X first, ChildRemoved, AncestryChanged children first, Changed
        // and the Parent signal. No Destroying, and nothing for the
        // descendants' own Parent.
        let mut events: Vec<&str> = got.split(' ').collect();
        events.sort_unstable();
        assert_eq!(
            events,
            ["bAC(X,nil)", "cAC(X,nil)", "dDR(X)", "gAC(X,nil)", "kCR(X)", "xAC(X,nil)", "xCh(Parent)", "xPa()"],
            "behavior {behavior}: {got}"
        );
        let order: Vec<&str> = got.split(' ').collect();
        let at = |tag: &str| order.iter().position(|e| e.starts_with(tag)).unwrap();
        assert!(at("dDR") < at("kCR") && at("kCR") < at("gAC"), "behavior {behavior}: {got}");
        assert!(at("gAC") < at("cAC") && at("cAC") < at("xAC") && at("bAC") < at("xAC"), "behavior {behavior}: {got}");
        assert!(at("xAC") < at("xCh") && at("xCh") < at("xPa"), "behavior {behavior}: {got}");
        assert_eq!(
            eval(&lua, "return statuses({'xDe', 'cDe', 'bDe', 'cPa', 'gPa', 'xCR', 'cCR', 'xNm', 'cNm', 'bEv'})"),
            "xDe=s cDe=s bDe=s cPa=s gPa=s xCR=s cCR=s xNm=s cNm=s bEv=s",
            "behavior {behavior}"
        );
        assert_eq!(
            eval(
                &lua,
                "return table.concat({tostring(X.Parent), C.Parent.Name, G.Parent.Name, B.Parent.Name, #X:GetChildren(), \
                 #X:GetDescendants(), tostring(X:IsDescendantOf(game)), tostring(K:FindFirstChild('X'))}, ' ')"
            ),
            "nil X C X 2 3 false nil",
            "behavior {behavior}"
        );
        // Still connected: a local rename, a Fire, a child moved out.
        lua.load("C.Name = 'Z'; X.Name = 'Y'; B:Fire(5); G.Parent = game:GetService('ReplicatedStorage')").exec().unwrap();
        pump(&lua, &sched);
        let mut later: Vec<String> = eval(&lua, "return took()").split(' ').map(str::to_owned).collect();
        later.sort_unstable();
        assert_eq!(later, ["bEv(5)", "cCR(G)", "cNm()", "gPa()", "xNm()"], "behavior {behavior}");
        // Not locked: the removed root and its descendants can be put back.
        lua.load("X.Parent = K; assert(X.Parent == K and X:IsDescendantOf(game) and C.Parent == X)").exec().unwrap();
        pump(&lua, &sched);
        assert_eq!(eval(&lua, "return statuses({'xDe', 'cDe', 'bDe'})"), "xDe=s cDe=s bDe=s", "behavior {behavior}");
    }
}

#[test]
fn a_respawn_unparents_the_old_character_before_character_removing() {
    for behavior in [IMMEDIATE, DEFERRED] {
        let (lua, ctx, sched) = runtime(behavior);
        lua.load(
            r#"
            local lp = game:GetService("Players").LocalPlayer
            CHR = lp.Character
            HUM, HRP = CHR.Humanoid, CHR.HumanoidRootPart
            KID = Instance.new("Folder")
            KID.Name = "Kid"
            KID.Parent = CHR
            for tag, sig in { cDe = CHR.Destroying, hDe = HUM.Destroying, rDe = HRP.Destroying, kDe = KID.Destroying,
                cPa = CHR:GetPropertyChangedSignal("Parent"), hPa = HUM:GetPropertyChangedSignal("Parent"),
                cAC = CHR.AncestryChanged, hAC = HUM.AncestryChanged, rAC = HRP.AncestryChanged,
                kAC = KID.AncestryChanged, pCR = lp.CharacterRemoving, pCA = lp.CharacterAdded,
                hNm = HUM:GetPropertyChangedSignal("Name") } do
                W(tag, sig)
            end
            W("CCR", CHR.ChildRemoved)
        "#,
        )
        .exec()
        .unwrap();
        pump(&lua, &sched);
        receive(&lua, &ctx, json!([{"kind":"remove","id":"chr"}]));
        pump(&lua, &sched);
        let got = eval(&lua, "return took()");
        let order: Vec<&str> = got.split(' ').collect();
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert_eq!(
            sorted,
            ["cAC(Tester,nil)", "cPa()", "hAC(Tester,nil)", "kAC(Tester,nil)", "pCR(Tester)", "rAC(Tester,nil)"],
            "behavior {behavior}: {got}"
        );
        let at = |tag: &str| order.iter().position(|e| e.starts_with(tag)).unwrap();
        // Children first, in their order, then the character, its Parent
        // signal, and then CharacterRemoving.
        assert!(at("rAC") < at("hAC") && at("hAC") < at("kAC") && at("kAC") < at("cAC"), "behavior {behavior}: {got}");
        assert!(at("cAC") < at("cPa") && at("cPa") < at("pCR"), "behavior {behavior}: {got}");
        receive(
            &lua,
            &ctx,
            json!([
                {"kind":"create","node":{"id":"chr2","class_name":"Model","name":"Tester","parent":"ws","properties":{}}},
                {"kind":"set","id":"player","fields":{"Character":{"$ref":"chr2"}}}
            ]),
        );
        pump(&lua, &sched);
        assert_eq!(eval(&lua, "return took()"), "pCA(Tester)", "behavior {behavior}");
        assert_eq!(
            eval(
                &lua,
                "return table.concat({tostring(CHR.Parent), HUM.Parent.Name, HRP.Parent.Name, KID.Parent.Name, #CHR:GetChildren(), \
                 tostring(game.Players.LocalPlayer.Character ~= CHR)}, ' ')"
            ),
            "nil Tester Tester Tester 3 true",
            "behavior {behavior}"
        );
        assert_eq!(
            eval(&lua, "return statuses({'cDe', 'hDe', 'rDe', 'kDe', 'hPa', 'CCR', 'hNm'})"),
            "cDe=s hDe=s rDe=s kDe=s hPa=s CCR=s hNm=s",
            "behavior {behavior}"
        );
        // The old character stays connected and unlocked: a script moves its
        // folder out and renames its humanoid.
        lua.load("KID.Parent = game:GetService('ReplicatedStorage'); HUM.Name = 'Old'").exec().unwrap();
        pump(&lua, &sched);
        let mut later: Vec<String> = eval(&lua, "return took()").split(' ').map(str::to_owned).collect();
        later.sort_unstable();
        assert_eq!(later, ["CCR(Kid)", "hNm()"], "behavior {behavior}");
    }
}

/// Round after round the server sends a tree and removes it again while the
/// script waits on its signals and connects to them through the signal
/// objects alone (code that keeps no reference to the instance): every tree
/// is let go of once no script can reach it, with what waited on it, and the
/// instance records, the signal records and the Luau heap stay flat. A tree
/// a waiting thread still references stays, with that thread, as a real
/// client keeps a waiter on a live instance and what it holds (probe dw
/// G03, G15, CHARGC).
#[test]
fn removal_and_wait_rounds_let_go_of_what_nothing_reaches() {
    for behavior in [IMMEDIATE, DEFERRED] {
        let (lua, ctx, sched) = runtime(behavior);
        lua.load(
            r#"
            weak = setmetatable({}, { __mode = "v" })
            function watch(model)
                for _, inst in { model, model:GetChildren()[1] } do
                    for _, sig in { inst:GetPropertyChangedSignal("Name"), inst.ChildAdded, inst.Destroying } do
                        weak[#weak + 1] = task.spawn(function() sig:Wait() end)
                        sig:Connect(function() end)
                    end
                end
                weak[#weak + 1] = model
            end
            function alive()
                local n = 0
                for _ in weak do n += 1 end
                return n
            end
        "#,
        )
        .exec()
        .unwrap();
        let mut sizes = Vec::new();
        for round in 0..6 {
            let mut create = Vec::new();
            for i in 0..40 {
                let id = format!("m{round}_{i}");
                create.push(json!({"kind":"create","node":{"id":id,"class_name":"Model","name":"M","parent":"ws","properties":{}}}));
                for part in 0..4 {
                    create.push(json!({"kind":"create","node":{"id":format!("{id}_p{part}"),"class_name":"Part","name":"P","parent":id,"properties":{}}}));
                }
            }
            receive(&lua, &ctx, Json::Array(create));
            lua.load("for _, m in workspace:GetChildren() do if m.Name == 'M' then watch(m) end end").exec().unwrap();
            pump(&lua, &sched);
            let removes: Vec<Json> =
                (0..40).map(|i| json!({"kind":"remove","id":format!("m{round}_{i}")})).collect();
            receive(&lua, &ctx, Json::Array(removes));
            pump(&lua, &sched);
            assert_eq!(
                lua.load("local n = 0 for _, v in weak do if type(v) == 'thread' and coroutine.status(v) == 'suspended' then n += 1 end end return n")
                    .eval::<i64>()
                    .unwrap(),
                40 * 6,
                "behavior {behavior}: the waiters wait on"
            );
            lua.gc_collect().unwrap();
            lua.gc_collect().unwrap();
            let retired = world::retire_unreachable_removals(&lua, &ctx);
            assert_eq!(retired, 40 * 5, "behavior {behavior}: round {round}");
            lua.gc_collect().unwrap();
            lua.gc_collect().unwrap();
            assert_eq!(lua.load("return alive()").eval::<i64>().unwrap(), 0, "behavior {behavior}: round {round}");
            let destroyed = ctx.borrow().nodes.destroyed_ids();
            ctx.borrow_mut().forget_destroyed(&destroyed);
            assert!(ctx.borrow().received_detached.is_empty());
            sizes.push((ctx.borrow().nodes.len(), super::signals::storage_bytes(&lua), lua.used_memory()));
        }
        let (first, last) = (sizes[1], sizes[sizes.len() - 1]);
        assert!(last.0 <= first.0, "behavior {behavior}: instances {sizes:?}");
        assert!(last.1 <= first.1 * 2 + 4096, "behavior {behavior}: signal storage {sizes:?}");
        assert!(last.2 <= first.2 + first.2 / 10, "behavior {behavior}: Luau heap {sizes:?}");

        // A waiter that holds the removed tree keeps it, and stays suspended.
        receive(
            &lua,
            &ctx,
            json!([{"kind":"create","node":{"id":"kept","class_name":"Model","name":"Kept","parent":"ws","properties":{}}}]),
        );
        lua.load(
            r#"
            local model = workspace.Kept
            held = setmetatable({ model = model }, { __mode = "v" })
            held.thread = task.spawn(function()
                local keep = model
                keep:GetPropertyChangedSignal("Name"):Wait()
            end)
            model = nil
        "#,
        )
        .exec()
        .unwrap();
        receive(&lua, &ctx, json!([{"kind":"remove","id":"kept"}]));
        pump(&lua, &sched);
        lua.gc_collect().unwrap();
        assert_eq!(world::retire_unreachable_removals(&lua, &ctx), 0, "behavior {behavior}");
        lua.gc_collect().unwrap();
        assert_eq!(
            eval(&lua, "return tostring(held.model ~= nil) .. ' ' .. coroutine.status(held.thread)"),
            "true suspended",
            "behavior {behavior}"
        );
    }
}

/// What a script still holds of a removed tree whose root nothing holds
/// (real 0.751 client, probes t3held2-4, 29 Dec 2026): the held instance
/// keeps itself and what is under it, and reads a nil Parent once the
/// ancestors are let go of, with no AncestryChanged, Parent or Destroying
/// signal; its siblings and the root go. When the script lets go of it too,
/// it goes.
#[test]
fn a_held_child_keeps_only_itself_and_what_is_under_it() {
    for behavior in [IMMEDIATE, DEFERRED] {
        let (lua, ctx, sched) = runtime(behavior);
        receive(
            &lua,
            &ctx,
            json!([
                {"kind":"create","node":{"id":"m","class_name":"Model","name":"House","parent":"ws","properties":{}}},
                {"kind":"create","node":{"id":"s1","class_name":"Part","name":"S1","parent":"m","properties":{}}},
                {"kind":"create","node":{"id":"s2","class_name":"Part","name":"S2","parent":"m","properties":{}}},
                {"kind":"create","node":{"id":"s3","class_name":"Part","name":"S3","parent":"m","properties":{}}},
                {"kind":"create","node":{"id":"t","class_name":"Folder","name":"T","parent":"s2","properties":{}}},
                {"kind":"create","node":{"id":"w","class_name":"Weld","name":"W","parent":"s2",
                    "properties":{"Part0":{"$ref":"s2"},"Part1":{"$ref":"s1"}}}}
            ]),
        );
        lua.load(
            r#"
            local house = workspace.House
            held = house.S2
            weak = setmetatable({ house = house, s1 = house.S1 }, { __mode = "v" })
            house = nil
        "#,
        )
        .exec()
        .unwrap();
        receive(&lua, &ctx, json!([{"kind":"remove","id":"m"}]));
        pump(&lua, &sched);
        // The removal itself: the held part is still under the house.
        assert_eq!(eval(&lua, "return held.Parent.Name .. ' ' .. tostring(held.Parent.Parent)"), "House nil", "behavior {behavior}");
        lua.load(
            r#"
            W("anc", held.AncestryChanged)
            W("par", held:GetPropertyChangedSignal("Parent"))
            W("des", held.Destroying)
            took()
        "#,
        )
        .exec()
        .unwrap();
        lua.gc_collect().unwrap();
        lua.gc_collect().unwrap();
        assert_eq!(world::retire_unreachable_removals(&lua, &ctx), 3, "behavior {behavior}: the house, S1 and S3");
        pump(&lua, &sched);
        assert_eq!(
            eval(
                &lua,
                "local kids = {} for _, c in held:GetChildren() do table.insert(kids, c.Name) end table.sort(kids)
                 return tostring(held.Parent) .. ' ' .. table.concat(kids, ',') .. ' ' .. held.Name .. ' [' .. took() .. '] '
                    .. statuses({'anc', 'par', 'des'})"
            ),
            "nil T,W S2 [] anc=s par=s des=s",
            "behavior {behavior}: cut loose silently, its subtree whole"
        );
        lua.gc_collect().unwrap();
        lua.gc_collect().unwrap();
        assert_eq!(eval(&lua, "return tostring(weak.house) .. ' ' .. tostring(weak.s1)"), "nil nil", "behavior {behavior}");
        {
            let world = ctx.borrow();
            assert!(world.received_detached.contains("s2"), "behavior {behavior}");
            assert!(!world.received_detached.contains("m"), "behavior {behavior}");
            assert_eq!(world.removal_counts.split_roots, 1);
            assert_eq!((world.removal_counts.held_roots, world.removal_counts.held_nodes), (1, 3));
            for id in ["m", "s1", "s3"] {
                assert!(!world.nodes.is_live(id), "behavior {behavior}: {id}");
            }
            for id in ["s2", "t", "w"] {
                assert!(world.nodes.is_live(id), "behavior {behavior}: {id}");
            }
        }
        // Holding on: nothing more goes.
        assert_eq!(world::retire_unreachable_removals(&lua, &ctx), 0, "behavior {behavior}");
        // Let go of: the rest goes, with what waited on it.
        lua.load("held = nil threads = {}").exec().unwrap();
        lua.gc_collect().unwrap();
        lua.gc_collect().unwrap();
        assert_eq!(world::retire_unreachable_removals(&lua, &ctx), 3, "behavior {behavior}: S2, T and W");
        assert!(ctx.borrow().received_detached.is_empty(), "behavior {behavior}");
        let destroyed = ctx.borrow().nodes.destroyed_ids();
        ctx.borrow_mut().forget_destroyed(&destroyed);
        for id in ["m", "s1", "s2", "s3", "t", "w"] {
            assert!(!ctx.borrow().nodes.contains_key(id), "behavior {behavior}: {id} forgotten");
        }
    }
}

/// A held part of a removed character keeps the whole character (real 0.751
/// client, probe t3held: the old character's Head, held after a respawn,
/// still reads the model with all its children).
#[test]
fn a_held_part_of_a_removed_character_keeps_the_character_whole() {
    let (lua, ctx, sched) = runtime(DEFERRED);
    receive(
        &lua,
        &ctx,
        json!([
            {"kind":"create","node":{"id":"npc","class_name":"Model","name":"Npc","parent":"ws","properties":{}}},
            {"kind":"create","node":{"id":"npc_head","class_name":"Part","name":"Head","parent":"npc","properties":{}}},
            {"kind":"create","node":{"id":"npc_torso","class_name":"Part","name":"Torso","parent":"npc","properties":{}}},
            {"kind":"create","node":{"id":"npc_hum","class_name":"Humanoid","name":"Humanoid","parent":"npc","properties":{}}}
        ]),
    );
    lua.load("held = workspace.Npc.Head").exec().unwrap();
    receive(&lua, &ctx, json!([{"kind":"remove","id":"npc"}]));
    pump(&lua, &sched);
    lua.gc_collect().unwrap();
    lua.gc_collect().unwrap();
    assert_eq!(world::retire_unreachable_removals(&lua, &ctx), 0);
    assert_eq!(eval(&lua, "return held.Parent.Name .. ' ' .. #held.Parent:GetChildren()"), "Npc 3");
    assert_eq!(ctx.borrow().removal_counts.held_nodes, 4);
    assert_eq!(ctx.borrow().removal_counts.whole_humanoid, [1, 4]);
    assert_eq!(ctx.borrow().removal_counts.whole_root_held, [0, 0]);
}

/// Brookhaven-like soak: round after round the server sends houses and
/// removes them again, and a script keeps one part of every house for good
/// (a connection whose function captures it, a table of doors). Only what is
/// held stays: the instance records grow by the held parts alone, not by
/// whole houses (before 29 Dec each kept house stayed whole: about 4k extra
/// records per 10 min in Brookhaven).
#[test]
fn removed_houses_with_one_held_part_release_the_rest() {
    const HOUSES: usize = 20;
    const PARTS: usize = 30;
    const ROUNDS: usize = 8;
    let (lua, ctx, sched) = runtime(DEFERRED);
    lua.load("keep = {}").exec().unwrap();
    let mut records = Vec::new();
    for round in 0..ROUNDS {
        let mut create = Vec::new();
        for h in 0..HOUSES {
            let id = format!("h{round}_{h}");
            create.push(json!({"kind":"create","node":{"id":id,"class_name":"Model","name":"House","parent":"ws","properties":{}}}));
            for p in 0..PARTS {
                let name = if p == 7 { "Door" } else { "Wall" };
                create.push(json!({"kind":"create","node":{"id":format!("{id}_p{p}"),"class_name":"Part","name":name,"parent":id,"properties":{}}}));
            }
        }
        receive(&lua, &ctx, Json::Array(create));
        lua.load(
            "for _, m in workspace:GetChildren() do if m.Name == 'House' then
                local door = m.Door
                door.Touched:Connect(function() return door end)
                table.insert(keep, door)
            end end",
        )
        .exec()
        .unwrap();
        pump(&lua, &sched);
        let removes: Vec<Json> = (0..HOUSES).map(|h| json!({"kind":"remove","id":format!("h{round}_{h}")})).collect();
        receive(&lua, &ctx, Json::Array(removes));
        pump(&lua, &sched);
        lua.gc_collect().unwrap();
        lua.gc_collect().unwrap();
        world::retire_unreachable_removals(&lua, &ctx);
        let destroyed = ctx.borrow().nodes.destroyed_ids();
        ctx.borrow_mut().forget_destroyed(&destroyed);
        records.push(ctx.borrow().nodes.len());
    }
    let growth = records[ROUNDS - 1] - records[0];
    // What a held door keeps under it (the TouchTransmitter its Touched connection made).
    let under = eval(&lua, "local n = {} for _, d in keep[1]:GetDescendants() do table.insert(n, d.ClassName) end return table.concat(n, ',')");
    let per_door = 1 + under.split(',').filter(|s| !s.is_empty()).count();
    eprintln!("RAM_T3_SOAK records per round {records:?} growth {growth} over {} rounds; each door keeps [{under}]", ROUNDS - 1);
    // Every round leaves its 20 doors (held for good), with what is under
    // them, and nothing else (8a687fcde: whole houses, 640 records a round).
    assert_eq!(growth, HOUSES * (ROUNDS - 1) * per_door, "{records:?}");
    assert!(per_door <= 2, "{under}");
    assert_eq!(eval(&lua, "return tostring(#keep) .. ' ' .. tostring(keep[1].Parent) .. ' ' .. keep[#keep].Name"), format!("{} nil Door", HOUSES * ROUNDS));
}
