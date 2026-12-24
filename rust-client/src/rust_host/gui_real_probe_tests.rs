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

/// What the probe `source` writes here, by case.
fn replay(source: &str) -> BTreeMap<String, String> {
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
    for _ in 0..200 {
        if written.borrow().lines().last() == Some("DONE") {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
        layout_memory::pass(&world, true);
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
            // Where flexed items start is off in the last digit or two of a
            // 32-bit float (their sizes are exact).
            "G1.flexThree",
            "G2.flexFill",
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
            // Where flexed items start (see gui11).
            "G2.shrinkThree",
            "G4.shrinkFour",
            "G5.fillThree",
            "G6.fillThreeNoPad",
            "G8.growThree",
            "G9.growSeven",
            "G11.fillNarrowFour",
        ],
    );
}
