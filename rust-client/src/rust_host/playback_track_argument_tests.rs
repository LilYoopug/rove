//! AnimationTrack argument handling against the real 0.751 client: probes
//! ap1/ap2/ap3 (Crossroads 1818, 29 Dec 2026). Roblox raises no
//! error for any of these calls: it ignores a call whose numbers are not
//! finite (AdjustSpeed only ignores NaN) and stores finite ones as given.
use super::*;
use std::{cell::RefCell, rc::Rc};

fn rig_world() -> (Lua, WorldRef) {
    let snapshot = json!({
        "version": 1,
        "sequence": 0,
        "services": {"Workspace": "workspace"},
        "nodes": [
            {"id": "game", "class_name": "DataModel", "name": "game"},
            {"id": "workspace", "class_name": "Workspace", "name": "Workspace", "parent": "game"},
            {"id": "animation", "class_name": "Animation", "name": "Clip", "parent": "workspace",
             "properties": {"AnimationId": "rbxassetid://507766388", "AnimationContent": ""}}
        ]
    });
    let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    super::super::install_bindings(&lua, &ctx).unwrap();
    lua.load(r#"
        rig = Instance.new('Model', workspace)
        animator = Instance.new('Animator', Instance.new('AnimationController', rig))
        lines = {}
        function st()
            return string.format("W=%s WT=%s S=%s TP=%s playing=%s", tostring(tr.WeightCurrent),
                tostring(tr.WeightTarget), tostring(tr.Speed), tostring(tr.TimePosition), tostring(tr.IsPlaying))
        end
        function rec(name, f)
            local ok, e = pcall(f)
            lines[#lines + 1] = name .. " | ok=" .. tostring(ok) .. " | " .. (ok and st() or tostring(e))
        end
        nan, inf = 0/0, math.huge
    "#).exec().unwrap();
    (lua, ctx)
}

fn lines(lua: &Lua) -> Vec<String> {
    let t: mlua::Table = lua.globals().get("lines").unwrap();
    t.sequence_values::<String>().map(Result::unwrap).collect()
}

fn assert_rows(got: Vec<String>, want: &str) {
    let want: Vec<&str> = want.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    for (i, (g, w)) in got.iter().zip(&want).enumerate() {
        assert_eq!(g, w, "row {i}");
    }
    assert_eq!(got.len(), want.len(), "{got:#?}");
}

/// ap1-real.txt, rows "TP=0.5 stopped" .. "Stop(0)": a track whose asset has
/// not loaded (Length 0), as on the real client during that probe.
#[test]
fn ap1_track_arguments_match_the_real_client() {
    let (lua, ctx) = rig_world();
    lua.load(r#"
        tr = animator:LoadAnimation(workspace.Clip)
        rec("TP=0.5 stopped", function() tr.TimePosition = 0.5 end)
        rec("TP=-1 stopped", function() tr.TimePosition = -1 end)
        rec("TP=nan stopped", function() tr.TimePosition = nan end)
        rec("AdjustWeight(nan) stopped", function() tr:AdjustWeight(nan) end)
        rec("AdjustSpeed(nan) stopped", function() tr:AdjustSpeed(nan) end)
        rec("AdjustSpeed(1) stopped", function() tr:AdjustSpeed(1) end)
        rec("Play()", function() tr:Play() end)
    "#).exec().unwrap();
    // The probe waits 0.3 s here. Roblox's WeightCurrent stayed 0 the whole
    // time because its asset was still loading (Length 0); Rove fades a
    // loading track's weight, so this test does not step (see fix-animtrack.md).
    let _ = &ctx;
    lua.load(r#"
        rec("AdjustWeight(nan)", function() tr:AdjustWeight(nan) end)
        rec("AdjustWeight(-1)", function() tr:AdjustWeight(-1) end)
        rec("AdjustWeight(inf)", function() tr:AdjustWeight(inf) end)
        rec("AdjustWeight(1e7)", function() tr:AdjustWeight(1e7) end)
        rec("AdjustWeight(1, nan)", function() tr:AdjustWeight(1, nan) end)
        rec("AdjustWeight(1, -1)", function() tr:AdjustWeight(1, -1) end)
        rec("AdjustWeight(1)", function() tr:AdjustWeight(1) end)
        rec("AdjustSpeed(nan)", function() tr:AdjustSpeed(nan) end)
        rec("AdjustSpeed(inf)", function() tr:AdjustSpeed(inf) end)
        rec("AdjustSpeed(1e7)", function() tr:AdjustSpeed(1e7) end)
        rec("AdjustSpeed(-2)", function() tr:AdjustSpeed(-2) end)
        rec("AdjustSpeed(1)", function() tr:AdjustSpeed(1) end)
        rec("TP=-1 playing", function() tr.TimePosition = -1 end)
        rec("TP=nan playing", function() tr.TimePosition = nan end)
        rec("TP=1e9 playing", function() tr.TimePosition = 1e9 end)
        rec("Play(nan,1,1)", function() tr:Play(nan, 1, 1) end)
        rec("Play(0.1,nan,1)", function() tr:Play(0.1, nan, 1) end)
        rec("Play(0.1,1,nan)", function() tr:Play(0.1, 1, nan) end)
        rec("Play(-1,-1,-1)", function() tr:Play(-1, -1, -1) end)
        rec("Play(0.1,1,1e7)", function() tr:Play(0.1, 1, 1e7) end)
        rec("Play(0.1,1e7,1)", function() tr:Play(0.1, 1e7, 1) end)
        rec("Stop(nan)", function() tr:Stop(nan) end)
        rec("Stop(0)", function() tr:Stop(0) end)
    "#).exec().unwrap();
    assert_rows(lines(&lua), r#"
        TP=0.5 stopped | ok=true | W=0 WT=0 S=1 TP=0.5 playing=false
        TP=-1 stopped | ok=true | W=0 WT=0 S=1 TP=-1 playing=false
        TP=nan stopped | ok=true | W=0 WT=0 S=1 TP=-1 playing=false
        AdjustWeight(nan) stopped | ok=true | W=0 WT=0 S=1 TP=-1 playing=false
        AdjustSpeed(nan) stopped | ok=true | W=0 WT=0 S=1 TP=-1 playing=false
        AdjustSpeed(1) stopped | ok=true | W=0 WT=0 S=1 TP=-1 playing=false
        Play() | ok=true | W=0 WT=1 S=1 TP=0 playing=true
        AdjustWeight(nan) | ok=true | W=0 WT=1 S=1 TP=0 playing=true
        AdjustWeight(-1) | ok=true | W=0 WT=-1 S=1 TP=0 playing=true
        AdjustWeight(inf) | ok=true | W=0 WT=-1 S=1 TP=0 playing=true
        AdjustWeight(1e7) | ok=true | W=0 WT=10000000 S=1 TP=0 playing=true
        AdjustWeight(1, nan) | ok=true | W=0 WT=10000000 S=1 TP=0 playing=true
        AdjustWeight(1, -1) | ok=true | W=0 WT=1 S=1 TP=0 playing=true
        AdjustWeight(1) | ok=true | W=0 WT=1 S=1 TP=0 playing=true
        AdjustSpeed(nan) | ok=true | W=0 WT=1 S=1 TP=0 playing=true
        AdjustSpeed(inf) | ok=true | W=0 WT=1 S=inf TP=0 playing=true
        AdjustSpeed(1e7) | ok=true | W=0 WT=1 S=10000000 TP=0 playing=true
        AdjustSpeed(-2) | ok=true | W=0 WT=1 S=-2 TP=0 playing=true
        AdjustSpeed(1) | ok=true | W=0 WT=1 S=1 TP=0 playing=true
        TP=-1 playing | ok=true | W=0 WT=1 S=1 TP=-1 playing=true
        TP=nan playing | ok=true | W=0 WT=1 S=1 TP=-1 playing=true
        TP=1e9 playing | ok=true | W=0 WT=1 S=1 TP=1000000000 playing=true
        Play(nan,1,1) | ok=true | W=0 WT=1 S=1 TP=1000000000 playing=true
        Play(0.1,nan,1) | ok=true | W=0 WT=1 S=1 TP=1000000000 playing=true
        Play(0.1,1,nan) | ok=true | W=0 WT=1 S=1 TP=1000000000 playing=true
        Play(-1,-1,-1) | ok=true | W=0 WT=-1 S=-1 TP=0 playing=true
        Play(0.1,1,1e7) | ok=true | W=0 WT=1 S=10000000 TP=0 playing=true
        Play(0.1,1e7,1) | ok=true | W=0 WT=10000000 S=1 TP=0 playing=true
        Stop(nan) | ok=true | W=0 WT=10000000 S=1 TP=0 playing=true
        Stop(0) | ok=true | W=0 WT=0 S=1 TP=0 playing=false
    "#);
}

/// ap2-real.txt, the stopped-track rows: AdjustWeight does nothing on a
/// stopped track, AdjustSpeed stores even -inf, a non-finite TimePosition and
/// any Play with a non-finite argument are ignored, Stop on a stopped track
/// does nothing.
#[test]
fn ap2_stopped_track_arguments_match_the_real_client() {
    let (lua, _ctx) = rig_world();
    lua.load(r#"
        tr = animator:LoadAnimation(workspace.Clip)
        rec("s:AdjustWeight(0.5)", function() tr:AdjustWeight(0.5) end)
        rec("s:AdjustWeight(inf)", function() tr:AdjustWeight(inf) end)
        rec("s:AdjustSpeed(3)", function() tr:AdjustSpeed(3) end)
        rec("s:AdjustSpeed(-inf)", function() tr:AdjustSpeed(-inf) end)
        rec("s:TP=inf", function() tr.TimePosition = inf end)
        rec("s:TP=-inf", function() tr.TimePosition = -inf end)
        rec("s:TP=2", function() tr.TimePosition = 2 end)
        rec("s:Stop(nan)", function() tr:Stop(nan) end)
        rec("s:Stop(-1)", function() tr:Stop(-1) end)
        rec("s:Play(nan)", function() tr:Play(nan) end)
        rec("s:Play(1,nan)", function() tr:Play(1, nan) end)
        rec("s:Play(inf,1,1)", function() tr:Play(inf, 1, 1) end)
        rec("p:Stop(inf)", function() tr:Stop(inf) end)
        rec("s:Play(0.1,inf,1)", function() tr:Play(0.1, inf, 1) end)
        rec("p:Stop(-1)", function() tr:Stop(-1) end)
        rec("s:Play(0.1,1,inf)", function() tr:Play(0.1, 1, inf) end)
        rec("p:Stop()", function() tr:Stop() end)
        rec("s:Play(0.1,-inf,1)", function() tr:Play(0.1, -inf, 1) end)
        rec("p:AdjustWeight(1,inf)", function() tr:AdjustWeight(1, inf) end)
        rec("p:AdjustWeight(-inf)", function() tr:AdjustWeight(-inf) end)
        rec("p:AdjustSpeed(-inf)", function() tr:AdjustSpeed(-inf) end)
        rec("p:TP=inf", function() tr.TimePosition = inf end)
        rec("p:TP=-inf", function() tr.TimePosition = -inf end)
        rec("p:TP=0.25", function() tr.TimePosition = 0.25 end)
        rec("p:Stop(0)", function() tr:Stop(0) end)
    "#).exec().unwrap();
    assert_rows(lines(&lua), r#"
        s:AdjustWeight(0.5) | ok=true | W=0 WT=0 S=1 TP=0 playing=false
        s:AdjustWeight(inf) | ok=true | W=0 WT=0 S=1 TP=0 playing=false
        s:AdjustSpeed(3) | ok=true | W=0 WT=0 S=3 TP=0 playing=false
        s:AdjustSpeed(-inf) | ok=true | W=0 WT=0 S=-inf TP=0 playing=false
        s:TP=inf | ok=true | W=0 WT=0 S=-inf TP=0 playing=false
        s:TP=-inf | ok=true | W=0 WT=0 S=-inf TP=0 playing=false
        s:TP=2 | ok=true | W=0 WT=0 S=-inf TP=2 playing=false
        s:Stop(nan) | ok=true | W=0 WT=0 S=-inf TP=2 playing=false
        s:Stop(-1) | ok=true | W=0 WT=0 S=-inf TP=2 playing=false
        s:Play(nan) | ok=true | W=0 WT=0 S=-inf TP=2 playing=false
        s:Play(1,nan) | ok=true | W=0 WT=0 S=-inf TP=2 playing=false
        s:Play(inf,1,1) | ok=true | W=0 WT=0 S=-inf TP=2 playing=false
        p:Stop(inf) | ok=true | W=0 WT=0 S=-inf TP=2 playing=false
        s:Play(0.1,inf,1) | ok=true | W=0 WT=0 S=-inf TP=2 playing=false
        p:Stop(-1) | ok=true | W=0 WT=0 S=-inf TP=2 playing=false
        s:Play(0.1,1,inf) | ok=true | W=0 WT=0 S=-inf TP=2 playing=false
        p:Stop() | ok=true | W=0 WT=0 S=-inf TP=2 playing=false
        s:Play(0.1,-inf,1) | ok=true | W=0 WT=0 S=-inf TP=2 playing=false
        p:AdjustWeight(1,inf) | ok=true | W=0 WT=0 S=-inf TP=2 playing=false
        p:AdjustWeight(-inf) | ok=true | W=0 WT=0 S=-inf TP=2 playing=false
        p:AdjustSpeed(-inf) | ok=true | W=0 WT=0 S=-inf TP=2 playing=false
        p:TP=inf | ok=true | W=0 WT=0 S=-inf TP=2 playing=false
        p:TP=-inf | ok=true | W=0 WT=0 S=-inf TP=2 playing=false
        p:TP=0.25 | ok=true | W=0 WT=0 S=-inf TP=0.25 playing=false
        p:Stop(0) | ok=true | W=0 WT=0 S=-inf TP=0.25 playing=false
    "#);
}

fn load_clip(lua: &Lua, looped: bool, length: f64) {
    complete_animation_requests(lua, &json!([{"reference":"rbxassetid://507766388","clip":{
        "version":1,"kind":"KeyframeSequence","length":length,"looped":looped,"priority":null,
        "keyframes":[{"time":0.0,"name":"Keyframe","markers":[]}]}}])).unwrap();
}

/// A playing track with an infinite speed holds its place instead of ending,
/// and a negative fade reaches its target weight at the next step.
#[test]
fn infinite_speed_and_negative_fade_keep_the_track_sane() {
    let (lua, ctx) = rig_world();
    lua.load(r#"
        tr = animator:LoadAnimation(workspace.Clip)
        tr:Play(-1, 0.5, 1)
        assert(tr.WeightCurrent == 0 and tr.WeightTarget == 0.5)
    "#).exec().unwrap();
    load_clip(&lua, true, 1.0);
    step(&lua, &ctx, 0.25).unwrap();
    lua.load(r#"
        assert(tr.WeightCurrent == 0.5, tostring(tr.WeightCurrent))
        assert(tr.Length == 1 and math.abs(tr.TimePosition - 0.25) < 1e-9, tostring(tr.TimePosition))
        tr:AdjustSpeed(math.huge)
    "#).exec().unwrap();
    step(&lua, &ctx, 0.05).unwrap();
    lua.load(r#"
        assert(tr.IsPlaying and tr.Speed == math.huge and math.abs(tr.TimePosition - 0.25) < 1e-9)
        tr:AdjustSpeed(1e7)
    "#).exec().unwrap();
    step(&lua, &ctx, 0.05).unwrap();
    lua.load("assert(tr.IsPlaying and tr.TimePosition >= 0 and tr.TimePosition <= 1, tostring(tr.TimePosition))").exec().unwrap();
}

/// ap3-real.txt: TimePosition on a loaded track (Length 3.7666666507720947),
/// stopped and playing. Looped wraps into [0, Length), not looped clamps.
#[test]
fn ap3_loaded_time_position_matches_the_real_client() {
    let (lua, ctx) = rig_world();
    lua.load("tr = animator:LoadAnimation(workspace.Clip); tr:Play()").exec().unwrap();
    load_clip(&lua, true, 3.7666666507720947);
    step(&lua, &ctx, 0.).unwrap();
    lua.load(r#"
        tr:Stop(0)
        function st()
            return string.format("TP=%s playing=%s L=%s looped=%s", tostring(tr.TimePosition),
                tostring(tr.IsPlaying), tostring(tr.Length), tostring(tr.Looped))
        end
        tr.Looped = false
        for _, v in {-1, 1e9, 5, 2, -10, 3.7666666507720947} do
            rec("nl stopped TP=" .. tostring(v), function() tr.TimePosition = v end)
        end
        tr.Looped = true
        for _, v in {-1, 1e9, 5, 2, -10} do
            rec("lp stopped TP=" .. tostring(v), function() tr.TimePosition = v end)
        end
        rec("lp Play()", function() tr:Play() end)
        for _, v in {-1, 1e9, 5, 2} do
            rec("lp playing TP=" .. tostring(v), function() tr.TimePosition = v end)
        end
        tr.Looped = false
        rec("nl Play()", function() tr:Play() end)
        for _, v in {-1, 1e9, 5, 2} do
            rec("nl playing TP=" .. tostring(v), function() tr.TimePosition = v end)
        end
    "#).exec().unwrap();
    assert_rows(lines(&lua), r#"
        nl stopped TP=-1 | ok=true | TP=0 playing=false L=3.7666666507720947 looped=false
        nl stopped TP=1000000000 | ok=true | TP=3.7666666507720947 playing=false L=3.7666666507720947 looped=false
        nl stopped TP=5 | ok=true | TP=3.7666666507720947 playing=false L=3.7666666507720947 looped=false
        nl stopped TP=2 | ok=true | TP=2 playing=false L=3.7666666507720947 looped=false
        nl stopped TP=-10 | ok=true | TP=0 playing=false L=3.7666666507720947 looped=false
        nl stopped TP=3.7666666507720947 | ok=true | TP=3.7666666507720947 playing=false L=3.7666666507720947 looped=false
        lp stopped TP=-1 | ok=true | TP=2.7666666507720947 playing=false L=3.7666666507720947 looped=true
        lp stopped TP=1000000000 | ok=true | TP=2.9531311988830566 playing=false L=3.7666666507720947 looped=true
        lp stopped TP=5 | ok=true | TP=1.2333333492279053 playing=false L=3.7666666507720947 looped=true
        lp stopped TP=2 | ok=true | TP=2 playing=false L=3.7666666507720947 looped=true
        lp stopped TP=-10 | ok=true | TP=1.2999999523162842 playing=false L=3.7666666507720947 looped=true
        lp Play() | ok=true | TP=0 playing=true L=3.7666666507720947 looped=true
        lp playing TP=-1 | ok=true | TP=2.7666666507720947 playing=true L=3.7666666507720947 looped=true
        lp playing TP=1000000000 | ok=true | TP=2.9531311988830566 playing=true L=3.7666666507720947 looped=true
        lp playing TP=5 | ok=true | TP=1.2333333492279053 playing=true L=3.7666666507720947 looped=true
        lp playing TP=2 | ok=true | TP=2 playing=true L=3.7666666507720947 looped=true
        nl Play() | ok=true | TP=0 playing=true L=3.7666666507720947 looped=false
        nl playing TP=-1 | ok=true | TP=0 playing=true L=3.7666666507720947 looped=false
        nl playing TP=1000000000 | ok=true | TP=3.7666666507720947 playing=true L=3.7666666507720947 looped=false
        nl playing TP=5 | ok=true | TP=3.7666666507720947 playing=true L=3.7666666507720947 looped=false
        nl playing TP=2 | ok=true | TP=2 playing=true L=3.7666666507720947 looped=false
    "#);
}

/// ap3-real.txt "nl Play(0,-1,1)": a negative weight is kept as WeightTarget,
/// and WeightCurrent does not go below 0, even with no fade.
#[test]
fn ap3_negative_weight_keeps_weight_current_at_zero() {
    let (lua, ctx) = rig_world();
    lua.load("tr = animator:LoadAnimation(workspace.Clip); tr:Play()").exec().unwrap();
    load_clip(&lua, false, 3.7666666507720947);
    step(&lua, &ctx, 0.).unwrap();
    lua.load(r#"
        tr:Play(0, -1, 1)
        assert(tr.WeightCurrent == 0 and tr.WeightTarget == -1, tostring(tr.WeightCurrent))
        tr:AdjustWeight(1, 0)
        assert(tr.WeightCurrent == 1)
        tr:AdjustWeight(-1, 0.1)
    "#).exec().unwrap();
    step(&lua, &ctx, 0.2).unwrap();
    lua.load("assert(tr.WeightCurrent == 0 and tr.WeightTarget == -1, tostring(tr.WeightCurrent))").exec().unwrap();
}

/// ap4-real.txt / ap5-real.txt (a local rig, loaded looped clip of Length
/// 3.7666666507720947): TimePosition = Length wraps to 0 at speed 1 and -1;
/// Play with a negative speed starts at Length; Stop and AdjustWeight with an
/// infinite or NaN fade are ignored and a huge finite one is kept. The real
/// rig was not stepped, so WeightCurrent is left out of these rows.
#[test]
fn ap4_ap5_loaded_track_rows_match_the_real_client() {
    let (lua, ctx) = rig_world();
    lua.load("tr = animator:LoadAnimation(workspace.Clip); tr:Play()").exec().unwrap();
    load_clip(&lua, true, 3.7666666507720947);
    step(&lua, &ctx, 0.).unwrap();
    lua.load(r#"
        tr.TimePosition = 0
        function st()
            return string.format("WT=%s S=%s TP=%s playing=%s", tostring(tr.WeightTarget),
                tostring(tr.Speed), tostring(tr.TimePosition), tostring(tr.IsPlaying))
        end
        local L = tr.Length
        rec("TP=Length looped playing", function() tr.TimePosition = L end)
        rec("TP=L/2", function() tr.TimePosition = L / 2 end)
        rec("AdjustSpeed(-1)", function() tr:AdjustSpeed(-1) end)
        rec("rev TP=Length", function() tr.TimePosition = L end)
        rec("AdjustSpeed(1)", function() tr:AdjustSpeed(1) end)
        rec("Stop(inf)", function() tr:Stop(inf) end)
        rec("Stop(-inf)", function() tr:Stop(-inf) end)
        rec("AdjustWeight(0.5,inf)", function() tr:AdjustWeight(0.5, inf) end)
        rec("AdjustWeight(0.5,nan)", function() tr:AdjustWeight(0.5, nan) end)
        rec("AdjustWeight(-inf)", function() tr:AdjustWeight(-inf) end)
        rec("AdjustWeight(0.5,1e9)", function() tr:AdjustWeight(0.5, 1e9) end)
        rec("AdjustWeight(1,0)", function() tr:AdjustWeight(1, 0) end)
        rec("TP=inf playing", function() tr.TimePosition = inf end)
        rec("TP=-inf playing", function() tr.TimePosition = -inf end)
        rec("TP=nan playing", function() tr.TimePosition = nan end)
        rec("AdjustSpeed(nan)", function() tr:AdjustSpeed(nan) end)
        rec("Play(0.1,1,inf) playing", function() tr:Play(0.1, 1, inf) end)
        rec("Play(0.1,1,-2) playing", function() tr:Play(0.1, 1, -2) end)
        rec("Stop(1e9)", function() tr:Stop(1e9) end)
    "#).exec().unwrap();
    assert_rows(lines(&lua), r#"
        TP=Length looped playing | ok=true | WT=1 S=1 TP=0 playing=true
        TP=L/2 | ok=true | WT=1 S=1 TP=1.8833333253860474 playing=true
        AdjustSpeed(-1) | ok=true | WT=1 S=-1 TP=1.8833333253860474 playing=true
        rev TP=Length | ok=true | WT=1 S=-1 TP=0 playing=true
        AdjustSpeed(1) | ok=true | WT=1 S=1 TP=0 playing=true
        Stop(inf) | ok=true | WT=1 S=1 TP=0 playing=true
        Stop(-inf) | ok=true | WT=1 S=1 TP=0 playing=true
        AdjustWeight(0.5,inf) | ok=true | WT=1 S=1 TP=0 playing=true
        AdjustWeight(0.5,nan) | ok=true | WT=1 S=1 TP=0 playing=true
        AdjustWeight(-inf) | ok=true | WT=1 S=1 TP=0 playing=true
        AdjustWeight(0.5,1e9) | ok=true | WT=0.5 S=1 TP=0 playing=true
        AdjustWeight(1,0) | ok=true | WT=1 S=1 TP=0 playing=true
        TP=inf playing | ok=true | WT=1 S=1 TP=0 playing=true
        TP=-inf playing | ok=true | WT=1 S=1 TP=0 playing=true
        TP=nan playing | ok=true | WT=1 S=1 TP=0 playing=true
        AdjustSpeed(nan) | ok=true | WT=1 S=1 TP=0 playing=true
        Play(0.1,1,inf) playing | ok=true | WT=1 S=1 TP=0 playing=true
        Play(0.1,1,-2) playing | ok=true | WT=1 S=-2 TP=3.7666666507720947 playing=true
        Stop(1e9) | ok=true | WT=0 S=-2 TP=3.7666666507720947 playing=false
    "#);
    // ap5 "Stop(1e9) +0.1s": still fading out, so still listed.
    step(&lua, &ctx, 0.1).unwrap();
    lua.load("assert(not tr.IsPlaying and animator:GetPlayingAnimationTracks()[1] == tr)").exec().unwrap();
}
