//! Probes run on a real 0.751 client, replayed here. Each probe in
//! `tests/fixtures/real-client/gui-probes` is the script as it ran on the
//! real client (24 Dec 2026, a 1000x600 window whose topbar takes 58 px) and
//! `<name>-real.txt` is what it wrote there: one line for each case,
//! `<case>=<ok> <readings>`. The same script runs here unchanged and every
//! case has to read the same, but for the cases listed with each probe,
//! which name what is still different and why. A listed case that reads the
//! same again fails the test too, so the list cannot go stale.

use super::gui::layout_memory;
use super::scheduler;
use super::world::World;
use mlua::Lua;
use serde_json::json;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// A world with the services a probe uses, a 1000x600 window whose topbar
/// takes 58 px, and a Luau state bound to it.
fn stage() -> (Rc<RefCell<World>>, Lua, Rc<RefCell<scheduler::Scheduler>>) {
    let snapshot = json!({
        "version": 1,
        "sequence": 1,
        "local_player": "player",
        "display": {"size": [1000, 600], "device_insets": [0, 0, 0, 0], "core_insets": [0, 58, 0, 0]},
        "services": {
            "Players": "players", "CoreGui": "core", "StarterGui": "starter", "ReplicatedStorage": "rs",
            "Workspace": "ws", "RunService": "run", "TweenService": "tween", "UserInputService": "uis"
        },
        "nodes": [
            {"id": "game", "class_name": "DataModel", "name": "game", "parent": null, "properties": {}},
            {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {}},
            {"id": "run", "class_name": "RunService", "name": "Run Service", "parent": "game", "properties": {}},
            {"id": "tween", "class_name": "TweenService", "name": "TweenService", "parent": "game", "properties": {}},
            {"id": "players", "class_name": "Players", "name": "Players", "parent": "game", "properties": {}},
            {"id": "player", "class_name": "Player", "name": "tester", "parent": "players", "properties": {}},
            {"id": "pg", "class_name": "PlayerGui", "name": "PlayerGui", "parent": "player", "properties": {}},
            {"id": "core", "class_name": "CoreGui", "name": "CoreGui", "parent": "game", "properties": {}},
            {"id": "starter", "class_name": "StarterGui", "name": "StarterGui", "parent": "game", "properties": {}},
            {"id": "uis", "class_name": "UserInputService", "name": "UserInputService", "parent": "game", "properties": {}},
            {"id": "rs", "class_name": "ReplicatedStorage", "name": "ReplicatedStorage", "parent": "game", "properties": {}}
        ]
    });
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    crate::rust_host::install_bindings(&lua, &world).unwrap();
    (world, lua, sched)
}

/// What the probe `source` writes here, by case.
fn replay(source: &str) -> BTreeMap<String, String> {
    replay_for(source, 200, Duration::from_millis(5))
}

/// `replay` through at most `frames` frames, `pause` apart.
fn replay_for(source: &str, frames: usize, pause: Duration) -> BTreeMap<String, String> {
    let (world, lua, sched) = stage();
    // The probe rewrites its whole output after each case.
    let written = Rc::new(RefCell::new(String::new()));
    let sink = Rc::clone(&written);
    let writefile = lua
        .create_function(move |_, (_name, text): (String, String)| {
            *sink.borrow_mut() = text;
            Ok(())
        })
        .unwrap();
    lua.globals().set("writefile", writefile).unwrap();
    // The real client ran it through an executor that names its chunk so.
    let chunk = lua.load(source).set_name("=Rove").into_function().unwrap();
    let spawn: mlua::Function = lua.load("return task.spawn").eval().unwrap();
    spawn.call::<()>(chunk).unwrap();
    // Frames go by while a probe waits: the engine lays out in each.
    for _ in 0..frames {
        if written.borrow().lines().last() == Some("DONE") {
            break;
        }
        std::thread::sleep(pause);
        layout_memory::pass(&world, true);
        super::gui::kept_layout_frame(&world);
        let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    let text = written.borrow().clone();
    assert!(text.lines().last() == Some("DONE"), "the probe did not finish:\n{text}");
    cases(text.strip_suffix("DONE").unwrap_or(&text))
}

/// The readings by case. A reading may hold line breaks of its own (a
/// ContentText with one), so a line that does not start as `<case>=` goes on
/// with the reading before it.
fn cases(text: &str) -> BTreeMap<String, String> {
    let mut all: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let start = line.split_once('=').filter(|(case, _)| {
            !case.is_empty() && case.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
        });
        match (start, all.last_mut()) {
            (Some((case, reading)), _) => all.push((case.to_owned(), reading.to_owned())),
            (None, Some((_, reading))) => {
                reading.push('\n');
                reading.push_str(line);
            }
            (None, None) => {}
        }
    }
    all.into_iter().collect()
}

/// Replays `source` and holds it to `real`, but for the cases in `differs`.
fn holds(source: &str, real: &str, differs: &[&str]) {
    let here = replay(source);
    let real = cases(real.trim_end().strip_suffix("DONE").unwrap_or(real));
    let differs: BTreeSet<&str> = differs.iter().copied().collect();
    let mut wrong = Vec::new();
    for (case, reading) in &real {
        let ours = here.get(case).map(String::as_str);
        let same = ours == Some(reading.as_str());
        match (same, differs.contains(case.as_str())) {
            (false, false) => wrong.push(format!("{case}\n  real {reading}\n  here {}", ours.unwrap_or("<missing>"))),
            (true, true) => wrong.push(format!("{case} reads as the real client now: take it off the list")),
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

macro_rules! probe {
    ($name:literal) => {
        (
            include_str!(concat!("../../../tests/fixtures/real-client/gui-probes/", $name, ".luau")),
            include_str!(concat!("../../../tests/fixtures/real-client/gui-probes/", $name, "-real.txt")),
        )
    };
}

/// Layouts and constraints of every kind at once, AutomaticSize in a grid,
/// TextScaled with AutomaticSize.
#[test]
fn gui6_layouts_together_and_automatic_text() {
    let (source, real) = probe!("gui6");
    holds(source, real, &[]);
}

/// TextScaled with and without TextWrapped and AutomaticSize.
#[test]
fn gui7_scaled_text() {
    let (source, real) = probe!("gui7");
    holds(
        source,
        real,
        &[
            // A label 0 wide: the real client breaks before the first glyph
            // too (one line more than there are glyphs).
            "S3.helloWrap",
        ],
    );
}

/// SortOrder Custom, grid spans and cell counts, write clamps.
#[test]
fn gui8_custom_order_and_grid_spans() {
    let (source, real) = probe!("gui8");
    holds(
        source,
        real,
        &[
            // The one reading of an order after a failed sort that probe
            // gui12 did not reproduce (c, a, b there; a, b, c in gui12).
            "C3.setCustomSortFunction",
            // UITableLayout orders its rows as they joined, whatever its
            // SortOrder.
            "C4.gridAndTable",
            // The probe reached these objects through `.Parent`, which the
            // executor hides under gethui: the real readings are its error.
            "V1.aspectRatio",
            "V2.uiScale",
            "V3.screenScale",
            "V4.flexRatios",
            "V6.sizeConstraint",
        ],
    );
}

/// TextScaled and TextWrapped following each other, layers with padding
/// and layouts, layouts in Folders, text under a UIScale.
#[test]
fn gui9_text_properties_and_layers() {
    let (source, real) = probe!("gui9");
    holds(
        source,
        real,
        &[
            // A layout parented again goes after the others (children are
            // kept in the order they joined, which Rove does not do yet).
            "P2.threeLayouts",
        ],
    );
}

/// The room automatic text has, RichText scaling, flex ratios, constraints
/// whose maximum is under their minimum, error texts, UITableLayout.
#[test]
fn gui10_text_room_and_flex() {
    let (source, real) = probe!("gui10");
    holds(
        source,
        real,
        &[
            // UITableLayout sizes every cell to its column and row; Rove
            // keeps the cells' own sizes.
            "T1.table",
            "T2.fillColumns",
            "T3.fillRows",
            "T4.fillBoth",
            "T5.padding",
            "T6.columnMajor",
            "T7.vertical",
            "T8.padded",
            "T9.aligned",
            "T10.rowSizes",
        ],
    );
}

/// TextScaled under a UIScale, recursive finds, SetCustomSortFunction,
/// rooms through several automatic parents, flex rounding, tiny boxes.
#[test]
fn gui11_scale_finds_and_custom_sort() {
    let (source, real) = probe!("gui11");
    holds(
        source,
        real,
        &[
            // A recursive find looks at a node's children before it goes
            // into them, child by child; Rove goes level by level.
            "F1.findOrder",
            // Descendants come parent first and in the order children
            // joined; Rove lists them level by level in the order made.
            "F3.descendantsAfterMoves",
            // A label 0 wide (see gui7).
            "H1.narrow",
            "H3.narrowOther",
        ],
    );
}

/// RichText with TextScaled, font size tags and UITextSizeConstraint;
/// MaxVisibleGraphemes, TextTruncate, LineHeight, a TextBox's placeholder,
/// spaces and newlines, TextSize limits, ContentText.
#[test]
fn gui13_rich_text_sizes_and_text_properties() {
    let (source, real) = probe!("gui13");
    holds(
        source,
        real,
        &[
            // The last step, a 1x1 label: the real client breaks before the
            // first glyph too (see gui7).
            "R1.steps",
            // Small caps read as wide as the plain text, and italic text
            // has metrics of its own (Rove measures italic upright).
            "R6.contentText",
            // TextTruncate changes TextBounds: the cut line with its
            // ellipsis (AtEnd) or the box's width (SplitWord).
            "M2.truncate",
            // A carriage return is as wide as a space and breaks no line.
            "M5.spaces",
            // Italic metrics; a weight the family lacks; and families the
            // real client had not loaded yet when it was read.
            "M9.fontFace",
        ],
    );
}

/// SetCustomSortFunction with other orders and item counts, where flexed
/// items start, text at very small sizes.
#[test]
fn gui12_custom_sort_and_small_text() {
    let (source, real) = probe!("gui12");
    holds(
        source,
        real,
        &[
            // Where flexed items start is off in the last digit or two of a
            // 32-bit float (their sizes are exact).
            "G6.fillThreeNoPad",
            "G8.growThree",
            "G9.growSeven",
            "G11.fillNarrowFour",
        ],
    );
}

/// A ScrollingFrame whose canvas sizes itself: what the Scale of its
/// children is of, the canvas, the window and the bars, how far it scrolls.
#[test]
fn gui14_automatic_canvas() {
    let (source, real) = probe!("gui14");
    holds(source, real, &[]);
}

/// AutomaticSize frames that hold children sized by Scale, with and without
/// a list; scroll bars that take room from the canvas; TextScaled in boxes
/// far larger than the text.
#[test]
fn gui15_automatic_size_and_scaled_children() {
    let (source, real) = probe!("gui15");
    holds(
        source,
        real,
        &[
            // A frame keeps the size it grew to when its own Size changes
            // and what it holds does not (base 100 to 40: still 156.25);
            // Rove measures it again (62.5).
            "N3.history",
            // RichText scaled into a very large box stops a little short of
            // the largest size that fits ("Hi" reads 2143, 2999 in 3000x3000
            // and 14277, 19983 in 20000x20000); Rove takes the largest.
            "T1.bigBoxes",
        ],
    );
}

/// What an AutomaticSize frame measures of children that hold others, that
/// size themselves, or both; lists in lists; what a ScrollingFrame's
/// children take their Scale of.
#[test]
fn gui16_automatic_size_chains() {
    let (source, real) = probe!("gui16");
    holds(source, real, &[]);
}

/// AutomaticSize with a UISizeConstraint, with UIPadding, through mixed
/// chains of plain and automatic frames, and with a Size given by Scale.
#[test]
fn gui17_automatic_size_limits_and_padding() {
    let (source, real) = probe!("gui17");
    holds(source, real, &[]);
}

/// Every probe again with each read laid out twice: from what the reads
/// before it left (see `gui::kept`) and from nothing. The two have
/// to read the same everywhere.
#[test]
fn reads_that_go_on_from_earlier_ones_read_as_from_nothing() {
    let probes = [
        ("gui6", probe!("gui6").0),
        ("gui7", probe!("gui7").0),
        ("gui8", probe!("gui8").0),
        ("gui9", probe!("gui9").0),
        ("gui10", probe!("gui10").0),
        ("gui11", probe!("gui11").0),
        ("gui12", probe!("gui12").0),
        ("gui13", probe!("gui13").0),
        ("gui14", probe!("gui14").0),
        ("gui15", probe!("gui15").0),
        ("gui16", probe!("gui16").0),
        ("gui17", probe!("gui17").0),
    ];
    for (name, source) in probes {
        let (_, differences) = super::gui::checking_layout_cache(|| replay(source));
        assert!(differences.is_empty(), "{name}: {} reads differ\n{}", differences.len(), differences.join("\n"));
    }
}

/// Trees of the shapes games build (self-sizing rows in self-sizing scroll
/// lists, hidden rows, nested menus, a layer that is on no screen), swept
/// in several orders with writes between: each read goes on from the ones
/// before it and reads what a layout from nothing reads.
#[test]
fn sweeps_over_self_sizing_lists_read_the_same_in_any_order() {
    let source = r#"
local core = game:GetService("CoreGui")
local out = {}
local function emit(case, text)
    out[#out + 1] = case .. "=" .. text
    writefile("sweep.txt", table.concat(out, "\n") .. "\n")
end
local A = Enum.AutomaticSize
local sg = Instance.new("ScreenGui"); sg.IgnoreGuiInset = true; sg.Parent = core
local all, layouts = {}, {}
local function keep(g) all[#all + 1] = g; return g end
for i = 1, 2 do
    local sf = keep(Instance.new("ScrollingFrame")); sf.Size = UDim2.new(0, 300, 0, 400); sf.Position = UDim2.new(0, 10 + i * 5, 0, 20)
    sf.CanvasSize = UDim2.new(0, 0, 0, 0); sf.AutomaticCanvasSize = A.Y; sf.Parent = sg
    local l = Instance.new("UIListLayout"); l.Padding = UDim.new(0, 3); l.Parent = sf; layouts[#layouts + 1] = l
    for r = 1, 6 do
        local row = keep(Instance.new("Frame")); row.Size = UDim2.new(1, 0, 0, 20); row.AutomaticSize = A.Y; row.Visible = r ~= 4; row.Parent = sf
        local p = Instance.new("UIPadding"); p.PaddingTop = UDim.new(0, 4); p.PaddingLeft = UDim.new(0, 6); p.Parent = row
        local body = keep(Instance.new("Frame")); body.Size = UDim2.new(1, -30, 0, 0); body.Position = UDim2.new(0, 30, 0, 0); body.AutomaticSize = A.Y; body.Parent = row
        local bl = Instance.new("UIListLayout"); bl.Padding = UDim.new(0, 2); bl.Parent = body; layouts[#layouts + 1] = bl
        local t = keep(Instance.new("TextLabel")); t.Size = UDim2.new(1, 0, 0, 0); t.AutomaticSize = A.Y; t.TextWrapped = true; t.TextSize = 14
        t.Text = "Row " .. r .. " " .. string.rep("some words here ", (r % 3) + 1); t.Parent = body
        local bar = keep(Instance.new("Frame")); bar.Size = UDim2.new(0.5, 0, 0, 6); bar.Parent = body
        local fill = keep(Instance.new("Frame")); fill.Size = UDim2.new(0.3 + r / 10, 0, 1, 0); fill.Parent = bar
    end
end
task.wait()
local parent = sg
for d = 1, 4 do
    local f = keep(Instance.new("Frame")); f.Size = UDim2.new(0, 200, 0, 30); f.Position = UDim2.new(0, 400, 0, 10 + d); f.AutomaticSize = A.XY; f.Parent = parent
    local l = Instance.new("UIListLayout"); l.Padding = UDim.new(0, 2); l.Parent = f; layouts[#layouts + 1] = l
    for k = 1, 3 do
        local c = keep(Instance.new("TextLabel")); c.Size = UDim2.new(0, 60, 0, 14); c.AutomaticSize = A.X; c.Text = "Item " .. k .. " of " .. d; c.TextSize = 14; c.Parent = f
    end
    local holder = keep(Instance.new("Frame")); holder.Size = UDim2.new(1, 0, 0.5, 0); holder.Parent = f
    parent = (d % 2 == 0) and holder or f
end
local grid = keep(Instance.new("Frame")); grid.Size = UDim2.new(0, 260, 0, 0); grid.Position = UDim2.new(0, 700, 0, 20); grid.AutomaticSize = A.Y; grid.Parent = sg
local gl = Instance.new("UIGridLayout"); gl.CellSize = UDim2.new(0.3, 0, 0, 40); gl.Parent = grid; layouts[#layouts + 1] = gl
for k = 1, 7 do local c = keep(Instance.new("TextLabel")); c.Text = "Cell " .. k; c.TextScaled = true; c.Parent = grid end
local function read(g)
    local s, p = g.AbsoluteSize, g.AbsolutePosition
    local acc = s.X + s.Y + p.X + p.Y
    if g:IsA("TextLabel") then local b = g.TextBounds; acc += b.X + b.Y + (g.TextFits and 1 or 0) end
    if g:IsA("ScrollingFrame") then acc += g.AbsoluteCanvasSize.Y + g.AbsoluteWindowSize.X + g.CanvasPosition.Y end
    return acc
end
local function contents() local acc = 0; for _, l in ipairs(layouts) do acc += l.AbsoluteContentSize.Y + l.AbsoluteContentSize.X end; return acc end
-- Each sweep yields as it goes (a stretch without a yield has to fit the
-- scheduler's slice); nothing else runs here, so the tree stays as it is.
local function forward()
    local acc = 0
    for i = 1, #all do acc += read(all[i]); if i % 16 == 0 then task.wait() end end
    return acc + contents()
end
local function backward()
    local acc = contents()
    for i = #all, 1, -1 do acc += read(all[i]); if i % 16 == 0 then task.wait() end end
    return acc
end
local first = forward()
task.wait()
local second = backward()
task.wait()
emit("orders", tostring(first == second) .. " " .. tostring(first == forward()))
for round = 1, 4 do
    task.wait()
    local g = all[(round * 11) % #all + 1]
    if round % 2 == 0 then
        g.Size = UDim2.new(g.Size.X.Scale, g.Size.X.Offset + 7, g.Size.Y.Scale, g.Size.Y.Offset + 3)
    else
        g.Visible = not g.Visible
    end
    local a = backward()
    task.wait()
    emit("round" .. round, tostring(a == forward()))
end
task.wait()

-- A list that shows nothing: its hidden row is read first.
local function hiddenList(readRowFirst, padded)
    local holder = Instance.new("Frame"); holder.Size = UDim2.new(0, 50, 0, 10); holder.AutomaticSize = A.XY; holder.Parent = sg
    if padded then local p = Instance.new("UIPadding"); p.PaddingLeft = UDim.new(0, 20); p.PaddingTop = UDim.new(0, 20); p.Parent = holder end
    local l = Instance.new("UIListLayout"); l.Padding = UDim.new(0, 5); l.FillDirection = Enum.FillDirection.Horizontal; l.Parent = holder
    local row = Instance.new("Frame"); row.Size = UDim2.new(0, 40, 0, 40); row.Visible = false; row.Parent = holder
    local seen = readRowFirst and row.AbsoluteSize or nil
    local c, s = l.AbsoluteContentSize, holder.AbsoluteSize
    return string.format("%s %s %s %s %s %s", tostring(c.X), tostring(c.Y), tostring(1 / c.X), tostring(1 / c.Y), tostring(s.X), tostring(s.Y)), seen
end
emit("hidden", (hiddenList(false, false)))
emit("hiddenRowFirst", (hiddenList(true, false)))
emit("hiddenPadded", (hiddenList(false, true)))
emit("hiddenPaddedRowFirst", (hiddenList(true, true)))
task.wait()

-- A layer on no screen: its rows are measured all the same.
local off = Instance.new("ScreenGui"); off.Parent = game:GetService("ReplicatedStorage")
local menu = Instance.new("Frame"); menu.Size = UDim2.new(0, 200, 0, 0); menu.AutomaticSize = A.Y; menu.Parent = off
local ml = Instance.new("UIListLayout"); ml.Parent = menu
local rows = {}
for k = 1, 4 do
    local t = Instance.new("TextLabel"); t.Size = UDim2.new(1, 0, 0, 0); t.AutomaticSize = A.Y; t.TextSize = 14; t.TextWrapped = true
    t.Text = string.rep("word ", k * 9); t.Parent = menu; rows[k] = t
end
local sizes = {}
for k = 4, 1, -1 do sizes[#sizes + 1] = tostring(rows[k].AbsoluteSize) end
for k = 1, 4 do sizes[#sizes + 1] = tostring(rows[k].AbsolutePosition) end
emit("offScreen", tostring(menu.AbsoluteSize) .. " " .. tostring(ml.AbsoluteContentSize))
task.wait()
-- The same rows in a frame of a set size: nothing measures them before they are read.
local plain = Instance.new("Frame"); plain.Size = UDim2.new(0, 200, 0, 300); plain.Parent = off
local pl = Instance.new("UIListLayout"); pl.Parent = plain
local plainRows = {}
for k = 1, 4 do
    local t = Instance.new("TextLabel"); t.Size = UDim2.new(1, 0, 0, 0); t.AutomaticSize = A.Y; t.TextSize = 14; t.TextWrapped = true
    t.Text = string.rep("word ", k * 9); t.Parent = plain; plainRows[k] = t
end
local read = {}
for k = 4, 1, -1 do read[#read + 1] = tostring(plainRows[k].AbsoluteSize.X) end
emit("offScreenPlain", table.concat(read, " ") .. " " .. tostring(pl.AbsoluteContentSize.X))
writefile("sweep.txt", table.concat(out, "\n") .. "\nDONE")
"#;
    let (read, differences) = super::gui::checking_layout_cache(|| replay(source));
    assert!(differences.is_empty(), "{} reads differ\n{}", differences.len(), differences.join("\n"));
    assert_eq!(read["orders"], "true true");
    for round in 1..=4 {
        assert_eq!(read[&format!("round{round}")], "true", "round {round}");
    }
    // Nothing shown is no content, and none below nothing: the frame keeps
    // its Size, with or without the hidden row read first.
    assert_eq!(read["hidden"], "0 0 inf inf 50 10");
    assert_eq!(read["hiddenRowFirst"], read["hidden"]);
    assert_eq!(read["hiddenPaddedRowFirst"], read["hiddenPadded"]);
    assert_eq!(read["offScreenPlain"], "200 200 200 200 200");
}

/// GUI trees of every kind (on screen, kept in storage in Folders, with no
/// parent, in a Model, on parts) read whole after each of some 110 changes:
/// to what layout reads of them, to where they are, to what is above them,
/// and to things layout does not read at all. Each read goes on from what
/// the reads before it kept for its tree (see `gui::kept`) and has to find
/// what a layout from nothing finds.
#[test]
fn layout_kept_by_tree_reads_as_from_nothing_after_every_kind_of_change() {
    let source = include_str!("../../../tests/fixtures/gui-layout/kept-stress.luau");
    let run = || replay_for(source, 20_000, Duration::ZERO);
    let (checked, differences) = super::gui::checking_layout_cache(run);
    assert!(differences.is_empty(), "{} reads differ\n{}", differences.len(), differences.join("\n"));
    assert!(checked.len() > 130, "{} steps", checked.len());
    assert!(checked.keys().all(|case| !case.starts_with('e')), "a change failed: {checked:?}");
    // Read straight from what is kept (a box an earlier pass left is
    // handed out with no pass at all), against those checked reads.
    let kept = run();
    for (case, reading) in &checked {
        assert_eq!(kept.get(case), Some(reading), "{case}");
    }
    assert_eq!(kept.len(), checked.len());
}

/// A UISizeConstraint is made with an infinite MaxSize, and a script limits
/// one axis alone with `Vector2.new(math.huge, 180)`: that is a limit like
/// any other, not a number layout cannot use. The tree is not followed frame
/// by frame as one holding a NaN is, and keeps its layout.
#[test]
fn an_infinite_max_size_is_a_limit_and_no_bad_number() {
    let (world, lua, _sched) = stage();
    lua.load(
        r#"
        local sg = Instance.new("ScreenGui"); sg.Parent = game:GetService("CoreGui")
        frame = Instance.new("Frame"); frame.Size = UDim2.new(0, 400, 0, 300); frame.Parent = sg
        limit = Instance.new("UISizeConstraint"); limit.Parent = frame
        child = Instance.new("Frame"); child.Size = UDim2.new(0.5, 0, 0.5, 0); child.Parent = frame
        function sizes() return frame.AbsoluteSize.X * 1000 + frame.AbsoluteSize.Y + child.AbsoluteSize.Y / 1000 end
        "#,
    )
    .exec()
    .unwrap();
    let read = || -> f64 { lua.load("return sizes()").eval().unwrap() };
    let frames = || {
        for _ in 0..3 {
            layout_memory::pass(&world, true);
            super::gui::kept_layout_frame(&world);
        }
    };
    for (max_size, expected) in [
        ("Vector2.new(math.huge, 180)", 400. * 1000. + 180. + 90. / 1000.),
        ("Vector2.new(math.huge, math.huge)", 400. * 1000. + 300. + 150. / 1000.),
        ("Vector2.new(250, math.huge)", 250. * 1000. + 300. + 150. / 1000.),
    ] {
        lua.load(format!("limit.MaxSize = {max_size}")).exec().unwrap();
        assert_eq!(read(), expected, "{max_size}");
        let kept = super::gui::kept_layout_counts();
        assert_eq!(kept.0, 1, "{max_size}");
        frames();
        assert_eq!(super::gui::kept_layout_counts(), kept, "{max_size}: frames leave its layout kept");
        assert_eq!(read(), expected, "{max_size}");
    }
    // A NaN there is a bad number still: the tree is followed at each frame.
    lua.load("limit.MaxSize = Vector2.new(0/0, 180)").exec().unwrap();
    let _ = read();
    assert_eq!(super::gui::kept_layout_counts().0, 1);
    frames();
    assert_eq!(super::gui::kept_layout_counts().0, 0, "a tree with a NaN is laid out again at every frame");
}

/// What a tree keeps of its layout outlives what layout does not read:
/// parts moving, resized and renamed, instances made elsewhere, writes to
/// other trees. A write to one of its own drops that tree's and no other.
#[test]
fn a_tree_keeps_its_layout_while_others_and_the_world_change() {
    let (world, lua, _sched) = stage();
    lua.load(
        r#"
        local core = game:GetService("CoreGui")
        local function screen(name)
            local sg = Instance.new("ScreenGui"); sg.Name = name; sg.Parent = core
            local list = Instance.new("Frame"); list.Size = UDim2.new(0, 200, 0, 0); list.AutomaticSize = Enum.AutomaticSize.Y; list.Parent = sg
            Instance.new("UIListLayout").Parent = list
            local rows = {}
            for i = 1, 8 do
                local row = Instance.new("TextLabel"); row.Size = UDim2.new(1, 0, 0, 20); row.Text = name .. i; row.Parent = list
                rows[i] = row
            end
            return { gui = sg, list = list, rows = rows }
        end
        A, B = screen("A"), screen("B")
        parts = {}
        for i = 1, 10 do local p = Instance.new("Part"); p.Anchored = true; p.Parent = workspace; parts[i] = p end
        function readAll(t)
            local acc = t.list.AbsoluteSize.Y
            for _, row in ipairs(t.rows) do acc += row.AbsolutePosition.Y + row.AbsoluteSize.X + row.TextBounds.X end
            return acc
        end
        "#,
    )
    .exec()
    .unwrap();
    let read = |what: &str| -> f64 { lua.load(format!("return readAll({what})")).eval().unwrap() };
    let exec = |code: &str| lua.load(code).exec().unwrap();
    let (a, b) = (read("A"), read("B"));
    let full = super::gui::kept_layout_counts();
    assert_eq!(full.0, 2, "both trees kept: {full:?}");
    assert!(full.1 >= 18, "{full:?}");

    // What layout does not read, with frames going by.
    exec(
        r#"for i, p in ipairs(parts) do p.CFrame = CFrame.new(i, 5, 0); p.Size = Vector3.new(2, 3, 4); p.Name = "moved"; p.Color = Color3.new(1, 0, 0) end
        for i = 1, 5 do Instance.new("Folder").Parent = game:GetService("ReplicatedStorage") end
        workspace.Gravity = 50"#,
    );
    for _ in 0..3 {
        layout_memory::pass(&world, true);
        super::gui::kept_layout_frame(&world);
    }
    assert_eq!(read("A"), a);
    assert_eq!(super::gui::kept_layout_counts(), full, "nothing layout reads changed");

    // Its own colours and transparencies, as a fade writes them.
    exec(
        r#"for _, row in ipairs(A.rows) do
            row.BackgroundColor3 = Color3.new(0, 1, 0); row.BackgroundTransparency = 0.5; row.BorderColor3 = Color3.new(1, 0, 1)
            row.TextColor3 = Color3.new(1, 1, 0); row.TextTransparency = 0.25
            row.TextStrokeColor3 = Color3.new(0, 0, 1); row.TextStrokeTransparency = 0.5
        end
        A.list.BackgroundTransparency = 1"#,
    );
    assert_eq!(read("A"), a);
    assert_eq!(super::gui::kept_layout_counts(), full, "a colour is nothing layout reads");
    let faded: f64 = lua
        .load("return A.rows[2].BackgroundTransparency + A.rows[2].TextTransparency + A.rows[2].TextColor3.R")
        .eval()
        .unwrap();
    assert_eq!(faded, 1.75);
    // A colour and a size in one go is a size all the same, whichever came
    // first.
    exec("A.rows[1].BackgroundTransparency = 0.25; A.rows[1].Size = UDim2.new(1, 0, 0, 30)");
    assert_eq!(read("A"), a + 10. * 8.);
    exec("A.rows[1].Size = UDim2.new(1, 0, 0, 20); A.rows[1].BackgroundTransparency = 0.75");
    assert_eq!(read("A"), a);

    // A write in B: B's goes, A's stays.
    exec("B.rows[3].Size = UDim2.new(1, 0, 0, 44)");
    assert_eq!(read("A"), a);
    let after = super::gui::kept_layout_counts();
    assert_eq!(after.0, 1, "{after:?}");
    assert_eq!(read("B"), b + 24. * 6.);
    assert_eq!(super::gui::kept_layout_counts().0, 2);

    // An instance arriving in A, one leaving it, and one of its own destroyed.
    exec("extra = Instance.new('Frame'); extra.Size = UDim2.new(1, 0, 0, 10); extra.LayoutOrder = -1; extra.Parent = A.list");
    assert_eq!(read("B"), b + 24. * 6.);
    assert_eq!(super::gui::kept_layout_counts().0, 1, "A dropped for what came into it");
    assert_eq!(read("A"), a + 10. * 9.);
    exec("extra.Parent = nil");
    assert_eq!(read("A"), a);
    exec("A.rows[8]:Destroy(); A.rows[8] = nil");
    assert_eq!(read("B"), b + 24. * 6.);
    assert_eq!(super::gui::kept_layout_counts().0, 1, "A dropped for what was destroyed in it");

    // A moves off the screen and back: what is above it changed.
    let seven = read("A");
    exec("A.gui.Parent = game:GetService('ReplicatedStorage')");
    let stored = read("A");
    exec("A.gui.Parent = game:GetService('CoreGui')");
    assert_eq!(read("A"), seven);
    assert_ne!(stored, 0.);
}
