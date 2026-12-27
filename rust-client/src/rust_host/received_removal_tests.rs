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
