//! When layout values fire their change signals, against a real 0.751
//! client. Each probe in `tests/fixtures/real-client/layout-signals` is the
//! script as it ran on the real client (26 Dec 2026, a 1000x600 window whose
//! topbar takes 58 px) in Natural Disaster Survival, an Immediate place
//! (`<name>-real-nds.txt`), and Murder Mystery 2, a Deferred one
//! (`<name>-real-mm2.txt`). A probe watches signals with `:Wait()` loops
//! and logs every fire with the frame steps around it; the same script runs
//! here through Rove's frame steps, and every case has to fire the same
//! values in the same order between the same frames, but for the cases
//! listed with each probe, which name what is still different and why. A
//! listed case that matches again fails the test too.
//!
//! Frames are compared by their PreAnimation alone (`A`): the engine lays
//! out between the PreRender and the PreAnimation, and Rove's other frame
//! steps come in another order (PreRender before RenderStepped, PreSimulation
//! before Stepped).

use super::frame_phases;
use super::scheduler;
use super::world::World;
use mlua::Lua;
use serde_json::json;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// A world with the services the probes use, a 1000x600 window whose topbar
/// takes 58 px, a Workspace replicated with `behavior` (Enum.SignalBehavior)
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
            "UserInputService": "uis"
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
            {"id": "rs", "class_name": "ReplicatedStorage", "name": "ReplicatedStorage", "parent": "game", "properties": {}}
        ]
    });
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    crate::rust_host::install_bindings(&lua, &world).unwrap();
    // What fires, and when, not how fast: a frame here lays out all that
    // changed (a debug build on a busy machine ran out of a frame's 2 ms in
    // the probes' first layouts). The budget has a test of its own.
    super::gui::layout_events::TEST_FRAME_BUDGET.with(|budget| budget.set(Some(Duration::from_secs(10))));
    (world, lua, sched)
}

const IMMEDIATE: i64 = 0;
const DEFERRED: i64 = 2;
const FRAME: f64 = 1. / 60.;

/// What the probe `source` writes to `name` here, by case, in a place with
/// `behavior`: the reading, then its signals and marks with the frames
/// between them.
fn replay(source: &str, name: &str, behavior: i64) -> BTreeMap<String, String> {
    let text = replay_text(source, name, behavior);
    cases(text.strip_suffix("DONE").unwrap_or(&text))
}

/// What the probe `source` writes to `name` here, as it wrote it.
fn replay_text(source: &str, name: &str, behavior: i64) -> String {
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
    // The probe times frames with os.clock: a frame here is 1/60 s of it.
    let clock = Rc::new(Cell::new(0.));
    let now = Rc::clone(&clock);
    let os: mlua::Table = lua.globals().get("os").unwrap();
    let timed = lua.create_table().unwrap();
    for pair in os.pairs::<mlua::Value, mlua::Value>() {
        let (key, value) = pair.unwrap();
        timed.set(key, value).unwrap();
    }
    timed.set("clock", lua.create_function(move |_, ()| Ok(now.get())).unwrap()).unwrap();
    lua.globals().set("os", timed).unwrap();
    let chunk = lua.load(source).set_name("=Rove").into_function().unwrap();
    let spawn: mlua::Function = lua.load("return task.spawn").eval().unwrap();
    spawn.call::<()>(chunk).unwrap();
    let started = Instant::now();
    for _ in 0..6000 {
        if written.borrow().lines().last() == Some("DONE") {
            break;
        }
        clock.set(clock.get() + FRAME);
        let report =
            frame_phases::step(&lua, &world, &sched, started, FRAME, Duration::from_millis(200)).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    let text = written.borrow().clone();
    assert!(text.lines().last() == Some("DONE"), "the probe did not finish:\n{text}");
    text
}

/// The cases of a probe's output, each as `<reading> | <signals>`, with the
/// frame steps but PreAnimation left out of the signals.
fn cases(text: &str) -> BTreeMap<String, String> {
    let mut all = BTreeMap::new();
    for line in text.lines() {
        let Some((case, reading)) = line.split_once('=') else { continue };
        if case.is_empty() || !case.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_') {
            continue;
        }
        let (head, tokens) = reading.split_once(" | ").unwrap_or((reading, ""));
        let tokens: Vec<&str> = tokens
            .split_whitespace()
            .filter(|token| !matches!(*token, "P" | "R" | "S" | "s" | "h" | "H" | "W"))
            .collect();
        // Frames after the last signal or mark say nothing.
        let end = tokens.iter().rposition(|token| *token != "A").map_or(0, |at| at + 1);
        all.insert(case.to_owned(), format!("{} | {}", head.trim_end(), tokens[..end].join(" ")));
    }
    all
}

/// Replays `source` and holds it to `real`, but for the cases in `differs`.
fn holds(source: &str, name: &str, behavior: i64, real: &str, differs: &[&str]) {
    let here = replay(source, name, behavior);
    let real = cases(real.trim_end().strip_suffix("DONE").unwrap_or(real));
    let differs: BTreeSet<&str> = differs.iter().copied().collect();
    let mut wrong = Vec::new();
    for (case, reading) in &real {
        let ours = here.get(case).map(String::as_str);
        let same = ours == Some(reading.as_str());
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
        include_str!(concat!("../../../tests/fixtures/real-client/layout-signals/", $name))
    };
}

/// The text cases where a thread in the probe's Changed `:Wait()` loop was
/// never resumed again on the real client, through the executor that ran the
/// probe: after a Text write to a text object that had been laid out, or a
/// Padding write to a UIListLayout, that object's Changed reached no waiting
/// thread of the executor's any more (abs2 A01 and A08, abs3 A11 to A13: a
/// new waiter got nothing either), while its property signals still did.
/// Here Changed fires there as it does everywhere else.
const EXECUTOR_CHANGED_WAITS: [&str; 12] = [
    "T01.text",
    "T02.textRead",
    "T04.textTwice",
    "T05.parentFirst",
    "T08.fitsOverflow",
    "T13.button",
    "T14.box",
    "T15.textWhileDisabled",
    "T16.textWhileInvisible",
    "T17.autoSizeText",
    "T18.richText",
    "L05.listPadding",
];

/// What is different in abs1 in either kind of place.
const ABS1_BOTH: [&str; 5] = [
    // The real client takes the camera the screen left out of Workspace, and
    // a few frames after it is made current again replaces it with a new
    // Camera; Rove keeps it.
    "C01.cameraSwap",
    "C02.cameraSwapRead",
    // A list item that is hidden stays where the list had it (10, 40 on a
    // real client, probe abs4 Q02); Rove places it by its own Position, so
    // its AbsolutePosition fires.
    "L07.listKidHidden",
    // A page added before the current page by name: the real client keeps
    // the current page, Rove keeps its index, so every page moves on.
    "L17.pageAdd",
    // A font is laid out once it has loaded, a frame after the write on the
    // real client; Rove's fonts are on hand (and the Changed waits of a
    // text object, see `EXECUTOR_CHANGED_WAITS`).
    "T11.fontEnum",
];

#[test]
fn abs1_immediate_place() {
    let mut differs: Vec<&str> = [EXECUTOR_CHANGED_WAITS.as_slice(), ABS1_BOTH.as_slice()].concat();
    differs.extend([
        // A write fires Changed once for the property and once for a view
        // of it (FontSize after TextSize, Font after FontFace, ContentText
        // after Text): an Immediate place resumes a Changed `:Wait()` thread
        // at the first, and the real client again before the second. Rove
        // runs a write's handlers when it returns, so such a thread sees the
        // first only (a connected handler sees both).
        "T03.textSize",
        "T06.unparentedText",
        "T07.unparentedTextRead",
        // A new font face is laid out once it has loaded, one or two frames
        // after the write on the real client; Rove's fonts are on hand.
        "T12.fontFreshFace",
    ]);
    holds(fixture!("abs1.luau"), "abs1.txt", IMMEDIATE, fixture!("abs1-real-nds.txt"), &differs);
}

#[test]
fn abs1_deferred_place() {
    let differs: Vec<&str> = [EXECUTOR_CHANGED_WAITS.as_slice(), ABS1_BOTH.as_slice()].concat();
    holds(fixture!("abs1.luau"), "abs1.txt", DEFERRED, fixture!("abs1-real-mm2.txt"), &differs);
}

/// What is different in abs2 in either kind of place.
const ABS2_BOTH: [&str; 9] = [
    // The executor's Changed waits (see `EXECUTOR_CHANGED_WAITS`).
    "A01.textParented",
    "A03.textNoAutoLocalize",
    "A05.textButton",
    "A06.textBox",
    "A07.textSizeThenText",
    "A08.listPadding",
    // The camera the screen left (see `ABS1_BOTH`).
    "C03.cameraSwapDetail",
    // A SurfaceGui on a part no camera sees is not laid out by a real
    // client; Rove lays out every enabled SurfaceGui in the DataModel.
    "P09.surfaceGui",
    // The real client toggled fullscreen (1000x600 to 1920x1080); Rove has
    // no window, and GuiService:ToggleFullscreen is unavailable.
    "Z01.windowResize",
];

#[test]
fn abs2_immediate_place() {
    let mut differs: Vec<&str> = ABS2_BOTH.to_vec();
    // A view of the property (ContentText after Text) reaches a Changed
    // `:Wait()` thread once (see `abs1_immediate_place`).
    differs.extend(["A02.textUnparented", "A04.textInRepStorageGui"]);
    holds(fixture!("abs2.luau"), "abs2.txt", IMMEDIATE, fixture!("abs2-real-nds.txt"), &differs);
}

#[test]
fn abs2_deferred_place() {
    holds(fixture!("abs2.luau"), "abs2.txt", DEFERRED, fixture!("abs2-real-mm2.txt"), &ABS2_BOTH);
}

#[test]
fn abs3_immediate_place() {
    holds(
        fixture!("abs3.luau"),
        "abs3.txt",
        IMMEDIATE,
        fixture!("abs3-real-nds.txt"),
        &[
            // The executor's Changed waits (see `EXECUTOR_CHANGED_WAITS`).
            "A11.labelPlayerGui",
            "A12.labelHui",
            "A13.labelWorkspaceGui",
            // A SurfaceGui's first layout came a frame later on the real
            // client, with the 3D scene that draws it.
            "P10.surfaceGuiOnScreen",
            // Fullscreen (see `ABS2_BOTH`).
            "Z02.fullscreenDetail",
        ],
    );
}

/// Replays the probe at `$ROVE_LAYOUT_PROBE` (writing `$ROVE_LAYOUT_OUT`) in an
/// Immediate place, or a Deferred one with `ROVE_LAYOUT_MODE=deferred`, and
/// prints what it wrote: for trying a probe here before it goes to a real
/// client.
#[test]
#[ignore]
fn replay_probe_from_environment() {
    let path = std::env::var("ROVE_LAYOUT_PROBE").expect("ROVE_LAYOUT_PROBE");
    let out = std::env::var("ROVE_LAYOUT_OUT").expect("ROVE_LAYOUT_OUT");
    let behavior = if std::env::var("ROVE_LAYOUT_MODE").as_deref() == Ok("deferred") { DEFERRED } else { IMMEDIATE };
    let source = std::fs::read_to_string(path).unwrap();
    println!("{}", replay_text(&source, &out, behavior));
}

#[test]
fn abs4_immediate_place() {
    holds(
        fixture!("abs4.luau"),
        "abs4.txt",
        IMMEDIATE,
        fixture!("abs4-real-nds.txt"),
        &[
            // A connection made where no frame lays the object out (a
            // disabled ScreenGui, no parent) after a layout had it: the
            // real client keeps what that layout wrote, and nothing fires
            // when it is laid out again where it was. Rove cannot tell that
            // layout from none and starts such a watch from zeros.
            "B03.connectInDisabledShownBefore",
            "B05.connectAfterUnparentThenBack",
            // A connection made after a write in the same frame: the real
            // client fires the write at its next layout, being still at what
            // the last layout wrote; Rove starts the watch from the value as
            // it reads now, which needs no layout of unwatched objects.
            "B08.connectAfterWrite",
            // A hidden list item (see `ABS1_BOTH`).
            "Q02.hiddenListItem",
            "Q03.hiddenListItemNeverRead",
        ],
    );
}

#[test]
fn abs5_immediate_place() {
    holds(
        fixture!("abs5.luau"),
        "abs5.txt",
        IMMEDIATE,
        fixture!("abs5-real-nds.txt"),
        &[
            // Destroying an instance leaves the threads waiting on its
            // signals waiting for ever on a real client; Rove resumes them,
            // with no value, whatever the signal (signals::detach_instance).
            "D01.destroyWatched",
            "D02.destroyScreenGui",
            "D03.unparentThenDestroyLater",
        ],
    );
}

/// A runtime with a ScreenGui on screen, and a frame stepper.
fn stepped(behavior: i64) -> (Rc<RefCell<World>>, Lua, impl Fn(usize)) {
    let (world, lua, sched) = stage(behavior);
    let (stepping, stepped_lua, stepped_sched) = (Rc::clone(&world), lua.clone(), Rc::clone(&sched));
    let started = Instant::now();
    let step = move |frames: usize| {
        for _ in 0..frames {
            let report = frame_phases::step(&stepped_lua, &stepping, &stepped_sched, started, FRAME, Duration::from_millis(200))
                .unwrap();
            assert!(report.errors.is_empty(), "{:?}", report.errors);
        }
    };
    (world, lua, step)
}

fn evaluated() -> usize {
    super::gui::layout_events::EVALUATED.with(|count| count.replace(0))
}

/// Watched values are worked out again only where something changed: a
/// still GUI costs nothing a frame, a change to another tree nothing in the
/// watched one, and a change to the watched tree lays it out once.
#[test]
fn watched_values_are_laid_out_only_when_their_tree_changes() {
    let (_world, lua, step) = stepped(IMMEDIATE);
    lua.load(r#"
        local pg = game:GetService("Players").LocalPlayer.PlayerGui
        local watched = Instance.new("ScreenGui", pg)
        rows = {}
        for i = 1, 20 do
            local row = Instance.new("TextLabel", watched)
            row.Size = UDim2.fromOffset(100, 20)
            row.Position = UDim2.fromOffset(0, 20 * i)
            row.Text = "row " .. i
            row:GetPropertyChangedSignal("TextBounds"):Connect(function() end)
            row.Changed:Connect(function() end)
            rows[i] = row
        end
        other = Instance.new("Frame", Instance.new("ScreenGui", pg))
    "#).exec().unwrap();
    step(3);
    evaluated();
    step(30);
    assert_eq!(evaluated(), 0, "a still GUI is not laid out again");
    lua.load("other.Size = UDim2.fromOffset(300, 300)").exec().unwrap();
    step(2);
    assert_eq!(evaluated(), 0, "another tree changed");
    lua.load("rows[1].Text = 'a longer row'").exec().unwrap();
    step(4);
    assert_eq!(evaluated(), 20, "the watched tree is laid out once");
    // After 600 frames with no read, what is kept of other trees goes; the
    // watched one stays, and still notices a change.
    step(650);
    evaluated();
    lua.load("rows[2].Text = 'longer still, a row'").exec().unwrap();
    step(4);
    assert_eq!(evaluated(), 20);
    // A read after a write lays out what it reads and a bounded number of
    // the others; the frame does the rest, and a read with nothing changed
    // lays out nothing.
    lua.load(r#"
        for i = 21, 120 do
            local row = Instance.new("TextLabel", rows[1].Parent)
            row.Text = "row " .. i
            row:GetPropertyChangedSignal("TextBounds"):Connect(function() end)
            rows[i] = row
        end
    "#).exec().unwrap();
    step(2);
    evaluated();
    lua.load("rows[3].Text = 'x'; local _ = rows[120].TextBounds").exec().unwrap();
    let read = evaluated();
    assert!((1..=33).contains(&read), "{read} laid out by one read");
    step(10);
    assert_eq!(evaluated(), 120 - read, "the frames lay out the rest, once each");
    lua.load("local _ = rows[120].TextBounds").exec().unwrap();
    assert_eq!(evaluated(), 0, "nothing changed since");
}

/// An instance nothing listens to any more is let go a few frames later; one
/// whose thread waits again in time is kept.
#[test]
fn watches_without_listeners_are_let_go() {
    let (_world, lua, step) = stepped(DEFERRED);
    lua.load(r#"
        local sg = Instance.new("ScreenGui", game:GetService("Players").LocalPlayer.PlayerGui)
        local f = Instance.new("Frame", sg)
        connection = f:GetPropertyChangedSignal("AbsoluteSize"):Connect(function() end)
        local g = Instance.new("Frame", sg)
        task.spawn(function()
            while true do
                g:GetPropertyChangedSignal("AbsoluteSize"):Wait()
            end
        end)
    "#).exec().unwrap();
    step(2);
    assert_eq!(super::gui::layout_events::followed(&lua), 2);
    lua.load("connection:Disconnect()").exec().unwrap();
    step(60);
    assert_eq!(super::gui::layout_events::followed(&lua), 1);
}

/// What a frame's layout fires reaches a connected handler with the new
/// value, in either kind of place, and once per change.
#[test]
fn a_connected_handler_sees_each_change_once() {
    for behavior in [IMMEDIATE, DEFERRED] {
        let (_world, lua, step) = stepped(behavior);
        lua.load(r#"
            local sg = Instance.new("ScreenGui", game:GetService("Players").LocalPlayer.PlayerGui)
            f = Instance.new("Frame")
            f.Size = UDim2.fromScale(0.5, 0.5)
            seen = {}
            f:GetPropertyChangedSignal("AbsoluteSize"):Connect(function()
                table.insert(seen, tostring(f.AbsoluteSize))
            end)
            f.Changed:Connect(function(name)
                if name == "AbsoluteSize" or name == "AbsolutePosition" then table.insert(seen, name) end
            end)
            f.Parent = sg
        "#).exec().unwrap();
        step(2);
        lua.load("f.Size = UDim2.fromOffset(40, 30); f.Size = UDim2.fromOffset(50, 30)").exec().unwrap();
        step(2);
        let seen: String = lua.load("return table.concat(seen, ' | ')").eval().unwrap();
        assert_eq!(seen, "AbsolutePosition | AbsoluteSize | 500, 271 | AbsoluteSize | 50, 30", "behavior {behavior}");
    }
}

/// A handler that writes the size it watches is laid out again at the next
/// frame, not inside the layout that fired it: one fire a frame, in either
/// kind of place.
#[test]
fn a_handler_that_resizes_what_it_watches_fires_once_a_frame() {
    for behavior in [IMMEDIATE, DEFERRED] {
        let (_world, lua, step) = stepped(behavior);
        lua.load(r#"
            frameNo = 0
            game:GetService("RunService").PreAnimation:Connect(function() frameNo += 1 end)
            local sg = Instance.new("ScreenGui", game:GetService("Players").LocalPlayer.PlayerGui)
            local f = Instance.new("Frame")
            f.Size = UDim2.fromOffset(10, 10)
            f.Parent = sg
            seen = {}
            f:GetPropertyChangedSignal("AbsoluteSize"):Connect(function()
                table.insert(seen, frameNo .. ":" .. f.AbsoluteSize.X)
                if #seen < 6 then
                    f.Size = UDim2.fromOffset(f.AbsoluteSize.X + 1, 10)
                end
            end)
        "#).exec().unwrap();
        step(10);
        let seen: String = lua.load("return table.concat(seen, ' ')").eval().unwrap();
        assert_eq!(seen, "1:10 2:11 3:12 4:13 5:14 6:15", "behavior {behavior}");
    }
}

/// A tree that changes at every frame (something in it turns) and holds
/// more watched values than a frame's time lays out still has each of them
/// laid out in turn, and does not keep another tree's change waiting.
#[test]
fn a_tree_that_changes_every_frame_does_not_starve_its_values_or_other_trees() {
    let (_world, lua, step) = stepped(DEFERRED);
    lua.load(r#"
        local pg = game:GetService("Players").LocalPlayer.PlayerGui
        local busy = Instance.new("ScreenGui", pg)
        spinner = Instance.new("Frame", busy)
        rows, seen = {}, {}
        for i = 1, 5 do
            local row = Instance.new("Frame", busy)
            row.Size = UDim2.fromOffset(100, 20)
            row:GetPropertyChangedSignal("AbsoluteSize"):Connect(function() seen[i] = true end)
            rows[i] = row
        end
        local quiet = Instance.new("ScreenGui", pg)
        other = Instance.new("Frame", quiet)
        otherSeen = 0
        other:GetPropertyChangedSignal("AbsoluteSize"):Connect(function() otherSeen += 1 end)
    "#).exec().unwrap();
    step(3);
    // A frame's time lays out one value.
    super::gui::layout_events::TEST_FRAME_BUDGET.with(|budget| budget.set(Some(Duration::ZERO)));
    lua.load("seen = {}; otherSeen = 0; for _, row in rows do row.Size = UDim2.fromOffset(120, 20) end; other.Size = UDim2.fromOffset(9, 9)")
        .exec()
        .unwrap();
    for turn in 0..12 {
        lua.load(format!("spinner.Rotation = {turn}")).exec().unwrap();
        step(1);
    }
    super::gui::layout_events::TEST_FRAME_BUDGET.with(|budget| budget.set(None));
    let seen: String = lua.load("local all = {} for i = 1, 5 do all[i] = seen[i] and 'y' or 'n' end return table.concat(all)").eval().unwrap();
    assert_eq!(seen, "yyyyy", "every row fired while the tree changed at every frame");
    let other: i64 = lua.load("return otherSeen").eval().unwrap();
    assert_eq!(other, 1, "the other tree fired");
}

/// What draws an object and never places it (a UIGradient, a UIStroke, a
/// UICorner) leaves the watched values of its tree alone: a shine that
/// turns a gradient at every frame lays out nothing.
#[test]
fn a_gradient_or_stroke_animating_lays_out_nothing() {
    let (_world, lua, step) = stepped(IMMEDIATE);
    lua.load(r#"
        local sg = Instance.new("ScreenGui", game:GetService("Players").LocalPlayer.PlayerGui)
        local title = Instance.new("TextLabel", sg)
        title.Text = "Shiny"
        title.Size = UDim2.fromOffset(200, 50)
        title.Changed:Connect(function() end)
        gradient = Instance.new("UIGradient", title)
        stroke = Instance.new("UIStroke", title)
        corner = Instance.new("UICorner", title)
        for i = 1, 10 do
            local row = Instance.new("Frame", sg)
            row:GetPropertyChangedSignal("AbsoluteSize"):Connect(function() end)
        end
    "#).exec().unwrap();
    step(3);
    evaluated();
    for turn in 0..20 {
        lua.load(format!(
            "gradient.Rotation = {turn}; gradient.Offset = Vector2.new({turn} / 20, 0); stroke.Thickness = 1 + {turn} % 3; stroke.Color = Color3.new({turn} / 20, 0, 0); corner.CornerRadius = UDim.new(0, {turn})"
        ))
        .exec()
        .unwrap();
        step(1);
    }
    assert_eq!(evaluated(), 0);
    // A write that places it still does.
    lua.load("sg = gradient.Parent.Parent; gradient.Parent.Size = UDim2.fromOffset(210, 50)").exec().unwrap();
    step(2);
    assert_eq!(evaluated(), 11);
}

/// Watches of destroyed instances, and of trees that went, are let go; what
/// a destroyed object's write would have fired never does.
#[test]
fn destroyed_watches_are_let_go_and_fire_nothing() {
    for behavior in [IMMEDIATE, DEFERRED] {
        let (world, lua, step) = stepped(behavior);
        lua.load(r#"
            pg = game:GetService("Players").LocalPlayer.PlayerGui
            fired = 0
            function cycle(n)
                local sg = Instance.new("ScreenGui", pg)
                for i = 1, n do
                    local f = Instance.new("Frame")
                    f.Size = UDim2.fromOffset(i, 10)
                    f.Parent = sg
                    f.Changed:Connect(function() fired += 1 end)
                    f:GetPropertyChangedSignal("AbsoluteSize"):Connect(function() fired += 1 end)
                    local loose = Instance.new("Frame")
                    loose:GetPropertyChangedSignal("AbsoluteSize"):Connect(function() fired += 1 end)
                    loose:Destroy()
                end
                return sg
            end
        "#).exec().unwrap();
        for _ in 0..10 {
            lua.load("current = cycle(50)").exec().unwrap();
            step(2);
            lua.load("current:Destroy(); current = nil").exec().unwrap();
            step(1);
        }
        lua.load(r#"
            local sg = Instance.new("ScreenGui", pg)
            d = Instance.new("Frame")
            d.Size = UDim2.fromOffset(10, 10)
            d.Parent = sg
            dc = Instance.new("Frame", d)
            dfired = 0
            d:GetPropertyChangedSignal("AbsoluteSize"):Connect(function() dfired += 1 end)
            dc:GetPropertyChangedSignal("AbsoluteSize"):Connect(function() dfired += 1 end)
            dsg = sg
        "#).exec().unwrap();
        step(3);
        lua.load("dfired = 0; fired = 0; d.Size = UDim2.fromOffset(50, 50); d:Destroy(); dsg:Destroy()").exec().unwrap();
        step(60);
        let (dfired, fired): (i64, i64) = lua.load("return dfired, fired").eval().unwrap();
        assert_eq!((dfired, fired), (0, 0), "behavior {behavior}");
        assert_eq!(super::gui::layout_events::followed(&lua), 0, "behavior {behavior}");
        let left = super::gui::layout_events::diagnostics(&lua, &world);
        assert_eq!((&left["trees"], &left["pending"], &left["parked"]), (&json!(0), &json!(0), &json!(0)), "{left}");
    }
}

/// A GUI made after the world renumbered its order (instances it had
/// forgotten left it, or the services swapped places) is still new to the
/// engine: its first layout fires, as any other's.
#[test]
fn a_gui_made_after_the_order_was_renumbered_fires_its_first_layout() {
    for behavior in [IMMEDIATE, DEFERRED] {
        let (world, lua, step) = stepped(behavior);
        lua.load(r#"junk = Instance.new("Part", workspace)"#).exec().unwrap();
        step(2);
        lua.load("junk:Destroy()").exec().unwrap();
        let parts = world.borrow().nodes.class_ids_unordered(&["Part"]);
        assert_eq!(world.borrow_mut().forget_destroyed(&parts), 1);
        lua.load(r#"
            local sg = Instance.new("ScreenGui", game:GetService("Players").LocalPlayer.PlayerGui)
            fired = {}
            sg:GetPropertyChangedSignal("AbsoluteSize"):Connect(function() table.insert(fired, tostring(sg.AbsoluteSize)) end)
        "#).exec().unwrap();
        step(2);
        let fired: String = lua.load("return table.concat(fired, ' | ')").eval().unwrap();
        assert_eq!(fired, "1000, 542", "behavior {behavior}");
    }
}
