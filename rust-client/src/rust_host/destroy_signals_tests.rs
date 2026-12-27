//! What Destroy does to the threads waiting on signals, against a real 0.751
//! client. Each probe in `tests/fixtures/real-client/destroy-signals` is the
//! script as it ran on the real client (26-27 Dec 2026, through the Mac
//! executor) in Natural Disaster Survival, an Immediate place
//! (`<name>-real-nds.txt`), and Murder Mystery 2, a Deferred one
//! (`<name>-real-mm2.txt`). A probe parks threads in `:Wait()` on the
//! signals of a small tree (K > X > {C > G, B}), destroys part of it (Destroy,
//! ClearAllChildren, Debris, a tween's Destroy) and logs, in order, every
//! thread that resumed, with what it got and what it saw, and at the end
//! whether each thread is still suspended; its GC section lets threads and
//! instances go and counts which a full collection takes. The same script
//! runs here through Rove's frame steps, and every case has to come out the
//! same but for the cases listed with each probe, which name what is still
//! different and why. A listed case that matches again fails the test too.
//!
//! Frames pass in real time (a probe times Debris and WaitForChild with
//! `os.clock`); the frame marks (`w<n>`) are left out of the comparison and
//! times are held to a tolerance. Sections that need a server (replicated
//! removals, the local character's respawn) are switched off here.

use super::frame_phases;
use super::scheduler;
use super::world::World;
use mlua::Lua;
use serde_json::json;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

const IMMEDIATE: i64 = 0;
const DEFERRED: i64 = 2;
const FRAME: Duration = Duration::from_micros(16_667);

/// A world with the services the probes use, a local player with a
/// PlayerGui, a Workspace replicated with `behavior` (Enum.SignalBehavior)
/// and a Luau state bound to it.
fn stage(behavior: i64) -> (Rc<RefCell<World>>, Lua, Rc<RefCell<scheduler::Scheduler>>) {
    let snapshot = json!({
        "version": 1,
        "sequence": 1,
        "local_player": "player",
        "display": {"size": [1000, 600], "device_insets": [0, 0, 0, 0], "core_insets": [0, 58, 0, 0]},
        "services": {
            "Players": "players", "CoreGui": "core", "StarterGui": "starter", "ReplicatedStorage": "rs",
            "Workspace": "ws", "RunService": "run", "Lighting": "lighting", "GuiService": "guis",
            "UserInputService": "uis", "Debris": "debris", "TweenService": "tweens"
        },
        "nodes": [
            {"id": "game", "class_name": "DataModel", "name": "game", "parent": null, "properties": {}},
            {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game",
             "properties": {"SignalBehavior": {"$enum": {"type": "SignalBehavior", "value": behavior}}}},
            {"id": "run", "class_name": "RunService", "name": "Run Service", "parent": "game", "properties": {}},
            {"id": "players", "class_name": "Players", "name": "Players", "parent": "game", "properties": {}},
            {"id": "player", "class_name": "Player", "name": "tester", "parent": "players", "properties": {}},
            {"id": "pg", "class_name": "PlayerGui", "name": "PlayerGui", "parent": "player", "properties": {}},
            {"id": "core", "class_name": "CoreGui", "name": "CoreGui", "parent": "game", "properties": {}},
            {"id": "starter", "class_name": "StarterGui", "name": "StarterGui", "parent": "game", "properties": {}},
            {"id": "lighting", "class_name": "Lighting", "name": "Lighting", "parent": "game", "properties": {}},
            {"id": "guis", "class_name": "GuiService", "name": "GuiService", "parent": "game", "properties": {}},
            {"id": "uis", "class_name": "UserInputService", "name": "UserInputService", "parent": "game", "properties": {}},
            {"id": "debris", "class_name": "Debris", "name": "Debris", "parent": "game", "properties": {}},
            {"id": "tweens", "class_name": "TweenService", "name": "TweenService", "parent": "game", "properties": {}},
            {"id": "rs", "class_name": "ReplicatedStorage", "name": "ReplicatedStorage", "parent": "game", "properties": {}}
        ]
    });
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    crate::rust_host::install_bindings(&lua, &world).unwrap();
    super::gui::layout_events::TEST_FRAME_BUDGET.with(|budget| budget.set(Some(Duration::from_secs(10))));
    (world, lua, sched)
}

/// What the probe `source` writes to `name` here, in a place with `behavior`,
/// with the sections that need a server switched off.
fn replay_text(source: &str, name: &str, behavior: i64) -> String {
    let source = source
        .replace("repl = true", "repl = false")
        .replace("char = true", "char = false");
    let (world, lua, sched) = stage(behavior);
    let written = Rc::new(RefCell::new(String::new()));
    let sink = Rc::clone(&written);
    let wanted = name.to_owned();
    let writefile = lua
        .create_function(move |_, (name, text): (String, String)| {
            if name == wanted {
                *sink.borrow_mut() = text;
            }
            Ok(())
        })
        .unwrap();
    lua.globals().set("writefile", writefile).unwrap();
    let chunk = lua.load(source).set_name("=Rove").into_function().unwrap();
    // A debug build on a busy machine takes its time over the GC section's
    // thousands of instances, which a probe makes without yielding.
    let policy = scheduler::TaskPolicy {
        slice: Duration::from_millis(5),
        total: Duration::from_secs(3600),
        resume_across_frames: true,
        non_yielding_limit: Duration::from_secs(600),
    };
    scheduler::enqueue_with_policy(&lua, chunk, mlua::MultiValue::new(), policy).unwrap();
    let started = Instant::now();
    let mut last = Instant::now();
    let mut next = Instant::now() + FRAME;
    while started.elapsed() < Duration::from_secs(900) {
        if written.borrow().lines().last() == Some("DONE") {
            break;
        }
        let now = Instant::now();
        if now < next {
            std::thread::sleep(next - now);
        }
        next = (next + FRAME).max(Instant::now());
        let elapsed = last.elapsed().as_secs_f64();
        last = Instant::now();
        super::services::tick(&lua, &world).unwrap();
        let report =
            frame_phases::step(&lua, &world, &sched, started, elapsed, Duration::from_millis(200)).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    let text = written.borrow().clone();
    assert!(text.lines().last() == Some("DONE"), "the probe did not finish:\n{text}");
    text
}

/// The lines of a probe's output that can be compared, by case: a case's
/// reading with its frame marks left out, a GC count without its timing.
fn cases(text: &str) -> BTreeMap<String, String> {
    let mut all = BTreeMap::new();
    for line in text.lines() {
        // A case's name (`O01.destroy`, `GC1`, `CHAR`), then `=` or a space.
        let end = line.find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '_')).unwrap_or(line.len());
        if end == 0 || end == line.len() {
            continue;
        }
        let rest = &line[end..];
        let (key, rest) = (line[..end].to_owned(), rest[rest.chars().next().map_or(0, char::len_utf8)..].to_owned());
        let reading = match key.as_str() {
            // What the session is, and what needs a server.
            "HEADER" | "REPL" | "CHAR" | "CHARGC" => continue,
            "GC0" | "GC1" | "GC2" | "WGC0" | "WGC1" | "WGCBULK" => untimed(&rest),
            // The bulk count: dw-v1 measured it in KB, which says nothing here.
            "GCBULK" => match rest.split_once("destroyed:") {
                Some((_, counts)) => counts.split(" | KB").next().unwrap_or(counts).trim().to_owned(),
                None => continue,
            },
            _ => rest
                .split_whitespace()
                .filter(|token| !(token.starts_with('w') && token[1..].parse::<u32>().is_ok()))
                .collect::<Vec<_>>()
                .join(" "),
        };
        all.insert(key, reading);
    }
    all
}

/// A GC line without its `cycles=`/`secs=` timing.
fn untimed(rest: &str) -> String {
    rest.split_whitespace()
        .filter(|part| !part.starts_with("cycles=") && !part.starts_with("secs="))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether two readings are the same, but for the times in them (a number
/// with two decimals: seconds, or a tween's progress), which may be a
/// frame or two apart.
fn same_reading(real: &str, here: &str) -> bool {
    fn split(text: &str) -> Vec<Result<f64, String>> {
        let mut parts = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            let at = rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len());
            if at > 0 {
                parts.push(Err(rest[..at].to_owned()));
                rest = &rest[at..];
                continue;
            }
            let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
            let number = &rest[..end];
            let timed = number.split_once('.').is_some_and(|(_, decimals)| decimals.len() == 2);
            parts.push(match number.parse::<f64>() {
                Ok(value) if timed => Ok(value),
                _ => Err(number.to_owned()),
            });
            rest = &rest[end..];
        }
        parts
    }
    let (real, here) = (split(real), split(here));
    real.len() == here.len()
        && real.iter().zip(&here).all(|(a, b)| match (a, b) {
            (Ok(a), Ok(b)) => (a - b).abs() <= (0.25 * a.abs()).max(0.1),
            (a, b) => a == b,
        })
}

/// Replays `source` and holds it to `real`, but for the cases in `differs`.
fn holds(source: &str, name: &str, behavior: i64, real: &str, differs: &[&str]) {
    let text = replay_text(source, name, behavior);
    let here = cases(&text);
    let real = cases(real);
    let differs: BTreeSet<&str> = differs.iter().copied().collect();
    let mut wrong = Vec::new();
    for (case, reading) in &real {
        let ours = here.get(case).map(String::as_str);
        let same = ours.is_some_and(|ours| same_reading(reading, ours));
        match (same, differs.contains(case.as_str())) {
            (false, false) => wrong.push(format!("{case}\n  real {reading}\n  here {}", ours.unwrap_or("<missing>"))),
            (true, true) => wrong.push(format!("{case} matches the real client now: take it off the list")),
            _ => {}
        }
    }
    for case in &differs {
        if !real.contains_key(*case) {
            wrong.push(format!("{case} is listed and is no case of this probe"));
        }
    }
    assert!(wrong.is_empty(), "{} of {} cases:\n{}", wrong.len(), real.len(), wrong.join("\n"));
}

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!("../../../tests/fixtures/real-client/destroy-signals/", $name))
    };
}

/// Replays the probe at `$ROVE_DESTROY_PROBE` (writing `$ROVE_DESTROY_OUT`) in
/// an Immediate place, or a Deferred one with `ROVE_DESTROY_MODE=deferred`,
/// and prints what it wrote: for trying a probe here before it goes to a real
/// client.
#[test]
#[ignore]
fn replay_destroy_probe_from_environment() {
    let path = std::env::var("ROVE_DESTROY_PROBE").expect("ROVE_DESTROY_PROBE");
    let out = std::env::var("ROVE_DESTROY_OUT").expect("ROVE_DESTROY_OUT");
    let behavior = if std::env::var("ROVE_DESTROY_MODE").as_deref() == Ok("deferred") { DEFERRED } else { IMMEDIATE };
    let source = std::fs::read_to_string(path).unwrap();
    println!("{}", replay_text(&source, &out, behavior));
}

/// A local Humanoid in an anchored model, its Health set to 0 (dw O15, O16
/// and O23): the real client neither kills it (no StateChanged to Dead, no
/// Died within 30 frames) nor fires its Changed for Health (only the Health
/// signal and HealthChanged). Rove's local Humanoid dies at once and fires
/// Changed("Health"). Not Destroy's doing: the Destroy events in these cases
/// are the same.
const LOCAL_HUMANOID_HEALTH: [&str; 2] = ["O15.humanoidKilledThenDestroyed", "O16.humanoidKilledAndDestroyed"];

#[test]
fn dw_immediate_place() {
    holds(fixture!("dw-v1.luau"), "dw.txt", IMMEDIATE, fixture!("dw-v1-real-nds.txt"), &LOCAL_HUMANOID_HEALTH);
}

#[test]
fn dw_deferred_place() {
    let differs: Vec<&str> = [LOCAL_HUMANOID_HEALTH.as_slice(), &["O23.humanoidHealthSignals"]].concat();
    holds(fixture!("dw.luau"), "dw.txt", DEFERRED, fixture!("dw-real-mm2.txt"), &differs);
}

#[test]
fn dwn_immediate_place() {
    holds(fixture!("dwn.luau"), "dwn.txt", IMMEDIATE, fixture!("dwn-real-nds.txt"), &["O23.humanoidHealthSignals"]);
}

#[test]
fn dwn_deferred_place() {
    holds(fixture!("dwn.luau"), "dwn.txt", DEFERRED, fixture!("dwn-real-mm2.txt"), &["O23.humanoidHealthSignals"]);
}

#[test]
fn dwg_immediate_place() {
    holds(fixture!("dwg.luau"), "dwg.txt", IMMEDIATE, fixture!("dwg-real-nds.txt"), &[]);
}

/// Steps `frames` frames as fast as they come (what the memory test does
/// needs no clock), and more until one begins with nothing left to run, so a
/// frame runs after the last Destroy: on a loaded machine a frame's budget
/// gets less done, and a Debris item destroyed in the last frame was still
/// held at the count, with the threads left waiting on it, until the frame
/// after.
fn run_frames(lua: &Lua, world: &Rc<RefCell<World>>, sched: &Rc<RefCell<scheduler::Scheduler>>, frames: usize) {
    let started = Instant::now();
    for stepped in 1.. {
        let queued = scheduler::snapshot(sched);
        let idle = queued.ready + queued.running == 0;
        super::services::tick(lua, world).unwrap();
        let report = frame_phases::step(lua, world, sched, started, 1. / 60., Duration::from_millis(200)).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        if (stepped >= frames && idle) || stepped >= frames + 600 {
            break;
        }
    }
}

/// A thread left waiting by a Destroy keeps nothing alive in Rove's own
/// tables (real 0.751 client, probe dw GC: 0 of 2000 such threads and their
/// folders survive a full collection): round after round of trees made,
/// waited on (their own signals, a child's, a BindableEvent's), destroyed by
/// Destroy, ClearAllChildren and Debris, and let go, the signal records, the
/// scheduler's task records, the instance handles and the Luau heap stay
/// where they were, and every destroyed instance can be forgotten.
#[test]
fn destroy_and_wait_loops_do_not_grow() {
    for behavior in [IMMEDIATE, DEFERRED] {
        let (world, lua, sched) = stage(behavior);
        lua.globals().set("inline", behavior == IMMEDIATE).unwrap();
        lua.load(r#"
            local RS = game:GetService("ReplicatedStorage")
            local Debris = game:GetService("Debris")
            kept = setmetatable({}, { __mode = "v" })
            function round(n)
                local box = Instance.new("Folder")
                box.Parent = RS
                for i = 1, n do
                    local f = Instance.new("Folder")
                    for _ = 1, 4 do Instance.new("Folder").Parent = f end
                    local b = Instance.new("BindableEvent")
                    b.Parent = f
                    -- What Debris takes is not in the box ClearAllChildren clears.
                    f.Parent = if i % 3 == 1 then RS else box
                    local child = f:GetChildren()[1]
                    for _, sig in { f:GetPropertyChangedSignal("Name"), f.ChildAdded, f.AttributeChanged, b.Event,
                        child.AncestryChanged, child.Changed, f.Destroying } do
                        kept[#kept + 1] = task.spawn(function()
                            local keep = f
                            sig:Wait()
                            keep = nil
                        end)
                    end
                    if inline then
                        -- Waits again inside the Destroy (an Immediate place runs
                        -- it there): disconnected at the end of the child's.
                        kept[#kept + 1] = task.spawn(function()
                            local keep = f
                            while true do
                                child.AncestryChanged:Wait()
                            end
                        end)
                    end
                    kept[#kept + 1] = f
                    if i % 3 == 0 then
                        f:Destroy()
                    elseif i % 3 == 1 then
                        Debris:AddItem(f, 0)
                    end
                end
                box:ClearAllChildren()
                box:Destroy()
            end
            function alive()
                local n = 0
                for _, v in kept do
                    n += 1
                end
                return n
            end
        "#).exec().unwrap();
        let mut sizes = Vec::new();
        for _ in 0..8 {
            // Nothing is collected before the count.
            lua.gc_stop();
            lua.load("round(150)").exec().unwrap();
            run_frames(&lua, &world, &sched, 3);
            // Those on signals no Destroy fires (Name, ChildAdded, AttributeChanged,
            // the BindableEvent) are left waiting, and the loops inside it.
            let suspended: i64 = lua
                .load("local n = 0 for _, v in kept do if type(v) == 'thread' and coroutine.status(v) == 'suspended' then n += 1 end end return n")
                .eval()
                .unwrap();
            let expected = if behavior == IMMEDIATE { 150 * 5 } else { 150 * 4 };
            assert_eq!(suspended, expected, "behavior {behavior}: threads left waiting");
            lua.gc_restart();
            lua.gc_collect().unwrap();
            lua.gc_collect().unwrap();
            run_frames(&lua, &world, &sched, 1);
            let alive: i64 = lua.load("return alive()").eval().unwrap();
            assert_eq!(alive, 0, "behavior {behavior}: threads or folders a full collection left");
            let signals = super::signals::diagnostics(&lua).unwrap();
            assert_eq!(signals.waiting_coroutines, 0, "behavior {behavior}: {signals:?}");
            // Every destroyed instance is unreachable now: the session forgets it.
            let destroyed = world.borrow().nodes.destroyed_ids();
            let cache = super::world::instance_cache_table(&lua, &world).unwrap();
            let held: Vec<&String> =
                destroyed.iter().filter(|id| !cache.raw_get::<mlua::Value>(id.as_str()).unwrap().is_nil()).collect();
            assert!(held.is_empty(), "behavior {behavior}: {} destroyed instances still have a handle", held.len());
            world.borrow_mut().forget_destroyed(&destroyed);
            sizes.push((
                world.borrow().nodes.len(),
                scheduler::snapshot(&sched).active_tasks,
                super::signals::storage_bytes(&lua),
                lua.used_memory(),
            ));
        }
        let (first, last) = (sizes[1], sizes[sizes.len() - 1]);
        assert!(last.0 <= first.0, "behavior {behavior}: instances {sizes:?}");
        assert!(last.1 <= first.1 + 8, "behavior {behavior}: scheduler tasks {sizes:?}");
        assert!(last.2 <= first.2 * 2 + 4096, "behavior {behavior}: signal storage {sizes:?}");
        assert!(last.3 <= first.3 + first.3 / 10, "behavior {behavior}: Luau heap {sizes:?}");
    }
}

/// ClearAllChildren lists the children once and again only after a Destroy
/// whose handlers changed the hierarchy (listing them after every Destroy
/// made a clear cost as many listings as there were children: 5000 parts
/// took 7.5 s where Rove took 0.26 s before). What it destroys is the same:
/// last child first, all of them with handlers that count, rename or
/// destroy a later sibling, and it stops when a handler parents a new child
/// in for the one destroyed (probe dwg R05).
#[test]
fn clear_all_children_relists_only_after_a_handler_moves_something() {
    for behavior in [IMMEDIATE, DEFERRED] {
        let (world, lua, sched) = stage(behavior);
        let read = |source: &str| -> String { lua.load(source).eval::<String>().unwrap() };
        lua.load(r#"
            local RS = game:GetService("ReplicatedStorage")
            function make(n)
                local box = Instance.new("Folder")
                box.Parent = RS
                for i = 1, n do
                    local f = Instance.new("Folder")
                    f.Name = "c" .. i
                    f.Parent = box
                end
                return box
            end
            order = {}
            counted = make(300)
            counted.ChildRemoved:Connect(function(c) order[#order + 1] = c.Name end)
            renamed = make(300)
            renamed.ChildRemoved:Connect(function(c)
                local first = renamed:FindFirstChild("c1")
                if first then first.Name = "c1" .. "x" end
            end)
            pruned = make(300)
            pruned.ChildRemoved:Connect(function(c)
                local next = pruned:FindFirstChild("c" .. (tonumber(c.Name:sub(2)) - 2))
                if next then next:Destroy() end
            end)
            refilled = make(10)
            refilled.ChildRemoved:Connect(function(c)
                if c.Name == "c7" then Instance.new("Folder", refilled).Name = "new" end
            end)
        "#).exec().unwrap();
        lua.load("counted:ClearAllChildren() renamed:ClearAllChildren() pruned:ClearAllChildren() refilled:ClearAllChildren()").exec().unwrap();
        run_frames(&lua, &world, &sched, 2);
        let counts = read("return #counted:GetChildren() .. '/' .. #renamed:GetChildren() .. '/' .. #pruned:GetChildren()");
        assert_eq!(counts, "0/0/0", "behavior {behavior}");
        let order = read("return order[1] .. ' ' .. order[2] .. ' ' .. order[300] .. ' ' .. #order");
        assert_eq!(order, "c300 c299 c1 300", "behavior {behavior}");
        let left = read("local names = {} for _, c in refilled:GetChildren() do names[#names + 1] = c.Name end return table.concat(names, ' ')");
        if behavior == IMMEDIATE {
            // The handler runs inside the clear: c7's Destroy leaves as many
            // children as there were, and the clear stops there.
            assert_eq!(left, "c1 c2 c3 c4 c5 c6 new", "behavior {behavior}");
        } else {
            // The handlers run after the clear: the new child comes after.
            assert_eq!(left, "new", "behavior {behavior}");
        }
    }
}
