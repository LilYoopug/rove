//! Local Roblox-style GUI layout and frame projection.
//!
//! This module projects only data already present in the local world snapshot.
//! It never fetches assets or estimates glyph metrics. Unsupported automatic
//! text sizing stays unavailable until the real text backend returns metrics.

use super::world::{self, WorldRef};
use serde_json::{json, Value as Json};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::{Rc, Weak},
    sync::Arc,
};

#[cfg(test)]
#[path = "gui_tests.rs"]
mod tests;
#[cfg(test)]
#[path = "gui_geometry_tests.rs"]
mod geometry_tests;
#[path = "part_order.rs"]
mod part_order;
#[path = "part_projections.rs"]
mod part_projections;
pub(super) use part_order::PartOrder;
#[path = "gui_momentum.rs"]
pub(super) mod momentum;
#[path = "gui_interaction.rs"]
pub(super) mod interaction;
#[path = "gui_layout_memory.rs"]
pub(super) mod layout_memory;
#[path = "gui_layout_kept.rs"]
mod kept;
#[path = "gui_layout_events.rs"]
pub(super) mod layout_events;

const MAX_DEPTH: usize = 128;
/// Layouts of each kind a pass remembers the answer of; the oldest go first.
const MAX_SOLVED: usize = 96;
const MAX_GUI: usize = 600;
const MAX_PARTS: usize = 1800;
const MAX_PLAYERS: usize = 256;
const MAX_BYTES: usize = 720_000;

#[derive(Clone, Copy, Debug, Default)]
struct Box2 {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    scale: f64,
    rotation: f64,
    // Layout, wrapping and canvas extents use the original axes. Only the
    // displayed center moves when an ancestor rotates.
    screen_offset: [f64; 2],
    attached: bool,
    /// The parent size this box's Size scale was taken of. A ScrollingFrame
    /// takes CanvasSize's scale of it too: {2,0},{0,0} in a 100x50 frame in a
    /// 1000x542 ScreenGui reads AbsoluteCanvasSize 2000, 50 on a real 0.751
    /// client (23 Dec 2026).
    basis: [f64; 2],
    /// Layout could not place this object (its position came out NaN): `x`
    /// and `y` are what it read before, and nothing below it is placed either
    /// (see `settle_bad_numbers`).
    no_place: bool,
    /// Its size came out NaN or infinite: nothing below it is measured.
    no_measure: bool,
    /// How much of `w` and `h` AutomaticSize added once what the object
    /// holds was laid out. That is laid out in the size before it (see
    /// `automatic_size_in_room`).
    grown: [f64; 2],
    /// The axes the object sizes itself on (AutomaticSize's bits, where a
    /// measurement ran) and what it leaves what it holds along them (see
    /// `Offered`).
    offer_axes: u8,
    offer: [f64; 2],
}

impl Box2 {
    fn sin_cos(self) -> (f64, f64) {
        // Keep quarter-turns exact, including on the edges of a clipped child.
        match self.rotation.rem_euclid(360.) {
            0. => (0., 1.),
            90. => (1., 0.),
            180. => (0., -1.),
            270. => (-1., 0.),
            degrees => degrees.to_radians().sin_cos(),
        }
    }

    fn inherit_rotation(&mut self, parent: Self) {
        self.screen_offset = parent.screen_offset;
        if parent.rotation != 0. {
            let dx = self.x + self.w * 0.5 - (parent.x + parent.w * 0.5);
            let dy = self.y + self.h * 0.5 - (parent.y + parent.h * 0.5);
            let (sin, cos) = parent.sin_cos();
            self.screen_offset[0] += dx * (cos - 1.) - dy * sin;
            self.screen_offset[1] += dx * sin + dy * (cos - 1.);
            self.rotation += parent.rotation;
        }
    }

    fn screen(mut self) -> Self {
        self.x += self.screen_offset[0];
        self.y += self.screen_offset[1];
        self.screen_offset = [0.; 2];
        self
    }

    /// The rectangle a box covers, with a negative width or height flipped
    /// to start at its other edge. A GuiObject keeps a negative AbsoluteSize
    /// (Size {0,-20},{0,24} reads -20, 24 on a real 0.751 client, 23 Dec
    /// 2026), but its children, clipping and input see this rectangle: a
    /// {1,0},{1,0} child of that frame at x 110 reads 20 wide at x 90.
    fn normalized(mut self) -> Self {
        if self.w < 0. {
            self.x += self.w;
            self.w = -self.w;
        }
        if self.h < 0. {
            self.y += self.h;
            self.h = -self.h;
        }
        self
    }
}

fn err(s: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(s.into())
}
fn prop(ctx: &WorldRef, id: &str, key: &str, default: Json) -> Json {
    prop_with(ctx, id, key, || default)
}
fn prop_with(ctx: &WorldRef, id: &str, key: &str, default: impl FnOnce() -> Json) -> Json {
    let w = ctx.borrow();
    w.styling.applied_value(&w, id, key)
        .or_else(|| world::get_property_from_world(&w, id, key).ok())
        .unwrap_or_else(default)
}
fn number(v: &Json, d: f64) -> f64 {
    v.as_f64().filter(|n| n.is_finite()).unwrap_or(d)
}
fn flag(v: &Json, d: bool) -> bool {
    v.as_bool().unwrap_or(d)
}
pub(super) fn udim(v: &Json, extent: f64, scale: f64) -> Option<f64> {
    let a = v.get("$udim")?.as_array()?;
    if a.len() != 2 {
        return None;
    }
    let n = number(&a[0], f64::NAN) * extent + number(&a[1], f64::NAN) * scale;
    n.is_finite().then_some(n)
}
fn udim2(v: &Json) -> Option<([f64; 2], [f64; 2])> {
    let a = v.get("$udim2")?.as_array()?;
    if a.len() != 2 {
        return None;
    }
    let x = a[0].get("$udim")?.as_array()?;
    let y = a[1].get("$udim")?.as_array()?;
    if x.len() != 2 || y.len() != 2 {
        return None;
    }
    let values = [
        number(&x[0], f64::NAN),
        number(&x[1], f64::NAN),
        number(&y[0], f64::NAN),
        number(&y[1], f64::NAN),
    ];
    values
        .iter()
        .all(|v| v.is_finite())
        .then_some(([values[0], values[1]], [values[2], values[3]]))
}
fn vector2(v: &Json) -> Option<[f64; 2]> {
    let a = v.get("$vector2")?.as_array()?;
    (a.len() == 2).then(|| [number(&a[0], f64::NAN), number(&a[1], f64::NAN)])
}
/// A stored number as it is, NaN and the infinities included (those are
/// stored tagged).
fn number_any(v: &Json) -> Option<f64> {
    if let Some(n) = v.as_f64() {
        return Some(n);
    }
    match v.get("$number").and_then(Json::as_str) {
        Some("nan") => Some(f64::NAN),
        Some("inf") => Some(f64::INFINITY),
        Some("-inf") => Some(f64::NEG_INFINITY),
        _ => None,
    }
}
/// A UDim2 with whatever its scales hold: layout takes NaN and infinite
/// scales as numbers (see `settle_bad_numbers`). Offsets are 32-bit integers.
fn udim2_any(v: &Json) -> Option<([f64; 2], [f64; 2])> {
    let a = v.get("$udim2")?.as_array()?;
    if a.len() != 2 {
        return None;
    }
    let x = a[0].get("$udim")?.as_array()?;
    let y = a[1].get("$udim")?.as_array()?;
    if x.len() != 2 || y.len() != 2 {
        return None;
    }
    Some((
        [number_any(&x[0])?, number_any(&x[1])?],
        [number_any(&y[0])?, number_any(&y[1])?],
    ))
}
fn vector2_any(v: &Json) -> Option<[f64; 2]> {
    let a = v.get("$vector2")?.as_array()?;
    if a.len() != 2 {
        return None;
    }
    Some([number_any(&a[0])?, number_any(&a[1])?])
}
/// A UDim against `extent`, NaN and infinities carried through.
fn udim_any(v: &Json, extent: f64, scale: f64) -> Option<f64> {
    let a = v.get("$udim")?.as_array()?;
    if a.len() != 2 {
        return None;
    }
    Some(number_any(&a[0])? * extent + number_any(&a[1])? * scale)
}
fn number_or_inf(v: &Json) -> Option<f64> {
    if let Some(n) = v.as_f64().filter(|n| n.is_finite()) {
        return Some(n);
    }
    match v.get("$number").and_then(Json::as_str) {
        Some("inf") => Some(f64::INFINITY),
        Some("-inf") => Some(f64::NEG_INFINITY),
        _ => None,
    }
}
#[derive(Clone, Copy)]
struct DisplayInfo {
    size: Option<[f64; 2]>,
    device_insets: [f64; 4],
    core_insets: [f64; 4],
    topbar_insets: Option<[f64; 4]>,
    /// Where GuiService.TopbarInset starts: right of the topbar's buttons.
    topbar_left: f64,
}

impl DisplayInfo {
    fn parse_insets(v: Option<&Json>) -> Option<[f64; 4]> {
        let a = v?.as_array().filter(|a| a.len() == 4)?;
        Some([
            number(&a[0], 0.),
            number(&a[1], 0.),
            number(&a[2], 0.),
            number(&a[3], 0.),
        ])
    }

    fn from_json(display: &Json) -> Self {
        let size = display
            .get("size")
            .and_then(Json::as_array)
            .filter(|a| a.len() == 2)
            .map(|a| [number(&a[0], 0.), number(&a[1], 0.)]);
        Self {
            size,
            device_insets: Self::parse_insets(display.get("device_insets")).unwrap_or([0.; 4]),
            core_insets: Self::parse_insets(display.get("core_insets"))
                .or_else(|| Self::parse_insets(display.get("device_insets")))
                .unwrap_or([0.; 4]),
            topbar_insets: Self::parse_insets(display.get("topbar_insets")),
            topbar_left: TOPBAR_MENU_WIDTH + TOPBAR_CHAT_ICON_WIDTH,
        }
    }

    /// TopbarSafeInsets when the host gives none: the area GuiService.TopbarInset
    /// reports (right of the menu buttons, as tall as the topbar), as
    /// left/top/right/bottom insets. HD Admin's and TopbarPlus's icons use it.
    fn topbar_area_insets(&self) -> [f64; 4] {
        let [width, height] = self.size.unwrap_or([0., 0.]);
        let bar = self.core_insets[1];
        let left = if bar > 0. { self.topbar_left.min(width) } else { 0. };
        [left, 0., 0., (height - bar).max(0.)]
    }

    /// ScreenGui layout and GuiService:GetInsetArea use the same origin:
    /// (0, 0) is the top left of the CoreUISafeInsets region.
    fn inset_area(&self, mode: i64) -> Result<[f64; 4], String> {
        let m = match mode {
            0 => [0.; 4],
            1 => self.device_insets,
            2 => self.core_insets,
            3 => self.topbar_insets.unwrap_or_else(|| self.topbar_area_insets()),
            _ => return Err("unknown ScreenInsets value".into()),
        };
        let [w, h] = self.size.unwrap_or([0., 0.]);
        Ok([
            m[0] - self.core_insets[0],
            m[1] - self.core_insets[1],
            (w - m[0] - m[2]).max(0.),
            (h - m[1] - m[3]).max(0.),
        ])
    }

    fn from_world(world: &world::World) -> Self {
        let mut display = match world.snapshot.get("display") {
            Some(value) => Self::from_json(value),
            // No display configured: Roblox's desktop client, whose topbar
            // takes the top 58 px (GetGuiInset() is 0, 58).
            None => Self {
                size: Some([1920.0, 1080.0]),
                device_insets: [0.; 4],
                core_insets: HEADLESS_CORE_INSETS,
                topbar_insets: None,
                topbar_left: 0.,
            },
        };
        display.topbar_left = topbar_left(world);
        display
    }
}

#[derive(Clone, Copy)]
struct GuiObjectLayoutProps {
    size: Option<([f64; 2], [f64; 2])>,
    position: Option<([f64; 2], [f64; 2])>,
    anchor: [f64; 2],
    rotation: f64,
    size_constraint: i64,
    automatic_size: i64,
    visible: bool,
    z_index: i64,
    clips_descendants: bool,
    layout_order: f64,
}

#[derive(Clone, Copy)]
struct UiSizeConstraintMod {
    raw_min: [f64; 2],
    raw_max: [f64; 2],
}

impl UiSizeConstraintMod {
    fn bounds_at_scale(self, scale: f64) -> ([f64; 2], [f64; 2]) {
        // A NaN scale makes the size itself NaN; the bounds stay numbers.
        let scale = if scale.is_nan() { 1.0 } else { scale.max(0.0) };
        let scale_min = |v: f64| -> f64 {
            if v.is_finite() {
                v.max(0.0) * scale
            } else if v > 0.0 {
                f64::INFINITY
            } else {
                0.0
            }
        };
        let min = [scale_min(self.raw_min[0]), scale_min(self.raw_min[1])];
        // A NaN bound bounds nothing: MaxSize (nan, inf) leaves a 100x50
        // frame 100x50, (30, nan) makes it 30x50 and MinSize (nan, 80) then
        // 30x80 on a real 0.751 client (24 Dec 2026, probe gui2).
        let scale_max = |v: f64, lo: f64| -> f64 {
            let scaled = if v.is_nan() || (v.is_infinite() && v > 0.0) {
                f64::INFINITY
            } else if v.is_finite() {
                v.max(0.0) * scale
            } else {
                0.0
            };
            scaled.max(lo)
        };
        let mut min = min;
        let mut max = [scale_max(self.raw_max[0], min[0]), scale_max(self.raw_max[1], min[1])];
        // A maximum under the minimum bounds nothing along that axis: a
        // 150x150 frame stays 150x150 with MinSize 200, 200 and MaxSize 100,
        // 100 (set in either order) and with MaxSize -5, -5, while MaxSize
        // 0, 0 makes it 0x0 (real 0.751 client, 24 Dec 2026, probe gui10).
        for axis in 0..2 {
            if self.raw_max[axis] < self.raw_min[axis].max(0.) {
                min[axis] = 0.;
                max[axis] = f64::INFINITY;
            }
        }
        (min, max)
    }
}

#[derive(Clone, Copy)]
struct UiAspectRatioMod {
    ratio: f64,
    aspect_type: i64,
    dominant_axis: i64,
}

fn apply_aspect_ratio_mod(
    aspect: UiAspectRatioMod,
    w: &mut f64,
    h: &mut f64,
    allow_scale_with_parent: bool,
) -> Result<(), String> {
    // A NaN ratio leaves no size (the frame reads what it read before, 0, 0
    // if it was never laid out) and an infinite one flattens it: a 100x50
    // frame reads 100, 0 at AspectRatio inf on a real 0.751 client (24 Dec
    // 2026, probe gui2).
    if aspect.ratio.is_nan() {
        *w = f64::NAN;
        *h = f64::NAN;
        return Ok(());
    }
    if aspect.ratio <= 0. {
        return Err("AspectRatio must be greater than zero".into());
    }
    if allow_scale_with_parent && aspect.aspect_type == 1 {
        if aspect.dominant_axis == 0 {
            if *w <= 0. {
                *w = 0.;
                *h = 0.;
            } else {
                *h = *w / aspect.ratio;
            }
        } else if *h <= 0. {
            *w = 0.;
            *h = 0.;
        } else {
            *w = *h * aspect.ratio;
        }
        return Ok(());
    }
    if *w <= 0. || *h <= 0. {
        *w = 0.;
        *h = 0.;
    } else if *w / *h > aspect.ratio {
        *w = *h * aspect.ratio;
    } else {
        *h = *w / aspect.ratio;
    }
    Ok(())
}

struct NodeModifiers {
    gui_children_range: (u32, u32),
    ui_scale: f64,
    /// A UIScale child was already read: only the first one counts.
    has_ui_scale: bool,
    size_constraint: Option<UiSizeConstraintMod>,
    aspect_constraint: Option<UiAspectRatioMod>,
    text_size_constraint: Option<Arc<str>>,
    padding: Option<Arc<str>>,
    list_layout: Option<Arc<str>>,
    grid_layout: Option<Arc<str>>,
    page_layout: Option<Arc<str>>,
    table_layout: Option<Arc<str>>,
    flex_item: Option<Arc<str>>,
    unsupported_constraint: Option<Box<str>>,
}

impl NodeModifiers {
    /// A layout arranges this container's children already. Only the first
    /// UIListLayout, UIGridLayout, UIPageLayout or UITableLayout child does:
    /// one added after it arranges nothing and reads AbsoluteContentSize 0,
    /// 0 (a UIPageLayout 0 along its pages and the container's extent
    /// across), until the first goes and it takes over. In a 200x200 frame
    /// with a UIListLayout, then a UIGridLayout, and two 10x30 frames, the
    /// list reads 10, 60 and the grid 0, 0; with the two made in the other
    /// order the grid reads 105, 20 and the list 0, 0 (real 0.751 client, 24
    /// Dec 2026, probe gui6). The first UIPadding, UISizeConstraint and
    /// UIAspectRatioConstraint win the same way.
    fn arranges(&self) -> bool {
        self.list_layout.is_some()
            || self.grid_layout.is_some()
            || self.page_layout.is_some()
            || self.table_layout.is_some()
    }

    /// `layout` is the one that arranges this container's children.
    fn arranged_by(&self, layout: &str) -> bool {
        [&self.list_layout, &self.grid_layout, &self.page_layout, &self.table_layout]
            .into_iter()
            .any(|own| own.as_deref() == Some(layout))
    }
}

impl Default for NodeModifiers {
    fn default() -> Self {
        Self {
            gui_children_range: (0, 0),
            ui_scale: 1.0,
            has_ui_scale: false,
            size_constraint: None,
            aspect_constraint: None,
            text_size_constraint: None,
            padding: None,
            list_layout: None,
            grid_layout: None,
            page_layout: None,
            table_layout: None,
            flex_item: None,
            unsupported_constraint: None,
        }
    }
}

struct SolvedListEntry {
    parent_id: Arc<str>,
    area_bits: [u64; 5],
    /// Solved for a measurement's first stage (see `LayoutScratch::
    /// measuring`): its items have the sizes that stage gives them.
    measured: bool,
    /// What a Scale Padding was taken of while the list's holder was
    /// measured (see `gap_key`).
    gap_bits: Option<[u64; 2]>,
    /// The last pass that solved or used this (see `LayoutScratch::pass`).
    pass: u64,
    items: Vec<(Arc<str>, [f64; 4])>,
    /// AbsoluteContentSize: what the items and the gaps between them take,
    /// wherever the alignment puts them.
    content: [f64; 2],
}

struct SolvedPageEntry {
    parent_id: Arc<str>,
    area_bits: [u64; 5],
    /// The last pass that solved or used this (see `LayoutScratch::pass`).
    pass: u64,
    items: Vec<(Arc<str>, [f64; 4])>,
    /// AbsoluteContentSize: one container's extent for each page.
    content: [f64; 2],
}

struct SolvedTableEntry {
    parent_id: Arc<str>,
    area_bits: [u64; 5],
    major_items: Vec<(Arc<str>, [f64; 4])>,
    cell_items: Vec<(Arc<str>, [f64; 4])>,
}

/// A UIGridLayout laid out in one container (see `solve_grid_layout`). Pairs
/// are [across, down].
struct SolvedGridEntry {
    parent_id: Arc<str>,
    area_bits: [u64; 5],
    /// The last pass that solved or used this (see `LayoutScratch::pass`).
    pass: u64,
    cell: [f64; 2],
    pad: [f64; 2],
    /// Where the alignment puts the cells in the container.
    offset: [f64; 2],
    /// Columns and rows in use.
    used: [usize; 2],
    corner: i64,
    /// Each item's first cell and the cells it spans.
    items: Vec<(Arc<str>, [usize; 2], [usize; 2])>,
    /// AbsoluteContentSize: the cells and the gaps between them.
    content: [f64; 2],
    /// Cell and padding come to nothing along the lines: the grid counts
    /// nothing.
    collapsed: bool,
}

#[derive(Clone, Copy)]
struct GuiPass {
    display: DisplayInfo,
    point: Option<[f64; 2]>, // None builds the preview using the same traversal.
    clip_rotated: bool,
}

#[derive(Clone, Copy)]
struct ScreenLayer {
    display_order: i64,
    screen_order: usize,
    z_behavior: i64,
}

struct GuiHit {
    display_order: i64,
    global_z: i64,
    clip: GuiClip,
    scroll: Option<Arc<str>>,
    id: Arc<str>,
}

/// What an object that sizes itself (AutomaticSize) leaves what it holds
/// along the axes it sizes itself on: its room less its padding (see
/// `automatic_room`).
#[derive(Clone, Copy)]
struct Offered {
    extent: [f64; 2],
    /// The axes it sizes itself on (AutomaticSize's bits).
    axes: i64,
    /// Set while the measurement that found this is still running.
    measuring: bool,
}

#[derive(Default)]
struct LayoutScratch {
    boxes: HashMap<Arc<str>, Box2>,
    auto_boxes_pool: Vec<HashMap<Arc<str>, Box2>>,
    visiting: Vec<Arc<str>>,
    /// The current guess for each AutomaticSize object being measured: a
    /// layout that asks for that object's box mid-measurement gets this guess
    /// instead of a cycle error (Roblox lays out against the current size).
    provisional: HashMap<Arc<str>, Box2>,
    props: HashMap<Arc<str>, GuiObjectLayoutProps>,
    modifiers: HashMap<Arc<str>, NodeModifiers>,
    gui_children_arena: Vec<Arc<str>>,
    solved_lists: Vec<SolvedListEntry>,
    solved_grids: Vec<SolvedGridEntry>,
    solved_pages: Vec<SolvedPageEntry>,
    solved_tables: Vec<SolvedTableEntry>,
    grid_occupancy: Vec<bool>,
    hits: Vec<GuiHit>,
    skipped_gui: usize,
    /// A box this pass came from a provisional AutomaticSize guess, so the
    /// pass's other boxes may rest on it and must not outlive the pass.
    used_provisional: bool,
    /// Provisional guesses read so far this pass.
    provisional_reads: u64,
    /// AutomaticSize results this pass, by every input that varies: nested
    /// AutomaticSize frames (5-6 deep in Adopt Me's menus) re-measure their
    /// subtree on each of the parent's fixed-point rounds.
    auto_memo: HashMap<(Arc<str>, [u64; 21]), Box2>,
    /// What each AutomaticSize object measured this pass leaves its children
    /// (see `automatic_room`), as its latest measurement found it.
    offered: HashMap<Arc<str>, Offered>,
    // Per-parent sibling slots in draw order. Do not reorder the layout
    // arena: list, grid and page layouts depend on its original order.
    paint_slots: Vec<(i64, u32)>,
    /// Lay out trees that are not on the local display the way the engine
    /// measures them for script reads (see `with_measure_scratch`).
    measure_detached: bool,
    /// The tree being read is outside the DataModel (see
    /// `with_unrooted_scratch`).
    unrooted: bool,
    /// First stages of AutomaticSize measurements running (see
    /// `automatic_size_in_room`): an object that sizes itself answers them
    /// with the size its own first stage gives it.
    measuring: u32,
    /// The object whose list is being measured, and the extents its Scale
    /// Padding is taken of meanwhile (see `automatic_size_in_room`).
    gap_basis: Option<(Arc<str>, [f64; 2])>,
    /// The canvas of each ScrollingFrame box this pass (see
    /// `scroll_canvas_parts`).
    canvas_memo: HashMap<(Arc<str>, [u64; 7]), [f64; 4]>,
    /// The boxes the passes before this one found in its tree (see `kept`).
    /// One for a container is used as it is; the object a pass is for is
    /// laid out again, for what else that works out.
    kept_boxes: HashMap<Arc<str>, Box2>,
    /// This pass is one of those that keep what they find (see `kept`).
    keeping: bool,
    /// Instances this pass read while `keeping`: the tree's members.
    seen: Vec<Arc<str>>,
    /// Instances outside the tree it read while `keeping`: the parts
    /// SurfaceGuis draw on.
    outside: Vec<Arc<str>>,
    /// This pass among those that share solved layouts (see `kept`); 0 for
    /// a pass that starts from nothing. A solved
    /// list, grid or page layout counts as this pass's own once the pass
    /// has solved or looked it up: what reads "the layout as solved here"
    /// (`lay_out_held`, `absolute_content_size`) goes by that, so it finds
    /// what a pass from nothing would have and no more.
    pass: u64,
}

impl LayoutScratch {
    fn reset_for_pass(&mut self) {
        self.measure_detached = false;
        self.unrooted = false;
        const CAP: usize = 256;
        self.boxes.clear();
        if self.boxes.capacity() > CAP * 2 {
            self.boxes.shrink_to(CAP);
        }
        for map in &mut self.auto_boxes_pool {
            map.clear();
            if map.capacity() > CAP {
                map.shrink_to(64);
            }
        }
        if self.auto_boxes_pool.len() > 4 {
            self.auto_boxes_pool.truncate(4);
        }
        self.visiting.clear();
        self.provisional.clear();
        if self.visiting.capacity() > MAX_DEPTH * 2 {
            self.visiting.shrink_to(MAX_DEPTH);
        }
        self.props.clear();
        if self.props.capacity() > CAP * 2 {
            self.props.shrink_to(CAP);
        }
        self.modifiers.clear();
        if self.modifiers.capacity() > CAP * 2 {
            self.modifiers.shrink_to(CAP);
        }
        self.gui_children_arena.clear();
        if self.gui_children_arena.capacity() > CAP * 4 {
            self.gui_children_arena.shrink_to(CAP);
        }
        self.solved_lists.clear();
        if self.solved_lists.capacity() > MAX_SOLVED {
            self.solved_lists.shrink_to(8);
        }
        self.solved_grids.clear();
        if self.solved_grids.capacity() > MAX_SOLVED {
            self.solved_grids.shrink_to(8);
        }
        self.solved_pages.clear();
        if self.solved_pages.capacity() > MAX_SOLVED {
            self.solved_pages.shrink_to(8);
        }
        self.solved_tables.clear();
        if self.solved_tables.capacity() > MAX_SOLVED {
            self.solved_tables.shrink_to(8);
        }
        self.kept_boxes.clear();
        if self.kept_boxes.capacity() > CAP * 2 {
            self.kept_boxes.shrink_to(CAP);
        }
        self.keeping = false;
        self.seen.clear();
        self.outside.clear();
        self.pass = 0;
        self.grid_occupancy.clear();
        if self.grid_occupancy.capacity() > 4096 {
            self.grid_occupancy.shrink_to(512);
        }
        self.hits.clear();
        self.skipped_gui = 0;
        self.used_provisional = false;
        self.provisional_reads = 0;
        self.auto_memo.clear();
        if self.auto_memo.capacity() > CAP * 4 {
            self.auto_memo.shrink_to(CAP);
        }
        self.offered.clear();
        if self.offered.capacity() > CAP * 4 {
            self.offered.shrink_to(CAP);
        }
        self.measuring = 0;
        self.gap_basis = None;
        self.canvas_memo.clear();
        if self.canvas_memo.capacity() > CAP {
            self.canvas_memo.shrink_to(64);
        }
        if self.hits.capacity() > CAP * 2 {
            self.hits.shrink_to(CAP);
        }
        self.paint_slots.clear();
        if self.paint_slots.capacity() > CAP * 4 {
            self.paint_slots.shrink_to(CAP);
        }
    }
}

thread_local! {
    static LAYOUT_SCRATCH: RefCell<LayoutScratch> = RefCell::new(LayoutScratch::default());
}

/// A layout pass for what a script reads (AbsoluteSize, TextBounds,
/// AbsoluteContentSize, ...). Read on a real 0.751 client, 23 Dec 2026, the
/// engine lays out every GUI tree that hangs off the DataModel, shown or not:
/// a ScreenGui in ReplicatedStorage or StarterGui is the screen less the
/// topbar (1000x542 in a 1000x600 window) and its contents, TextBounds and
/// layouts are measured inside it; a SurfaceGui reads its CanvasSize; a
/// BillboardGui outside Workspace and the player's GUI reads 0, 0; a GuiObject
/// whose parent is no layer at all (a Frame in a ModuleScript) is sized
/// against 0, 0 (Size {1,0},{0,32} reads 0, 32). A GUI tree with no
/// DataModel-side root (an unparented Frame) is not measured this way.
fn with_measure_scratch<R>(f: impl FnOnce(&mut LayoutScratch) -> R) -> R {
    with_layout_scratch(|scratch| {
        scratch.measure_detached = true;
        f(scratch)
    })
}

/// A layout pass for a script read in a GUI tree outside the DataModel. The
/// engine lays those out too, at once (real 0.751 client, 24 Dec 2026, probes
/// gui1 and gui2, in a 1000x600 window):
///
/// - A ScreenGui that was never in the DataModel is 800x600 at 0, 0, whatever
///   its insets, and its contents lay out in it as usual: UIScale on the
///   layer or a frame, lists, grids, padding, constraints, AutomaticSize and
///   a ScrollingFrame's canvas all read as they do on screen.
/// - A ScreenGui that left the DataModel (`Parent = nil`, or destroyed) keeps
///   the box it had, 0, -58 1000x600 with IgnoreGuiInset and 0, 0 1000x542
///   without, and its contents lay out in that box. Their AbsolutePosition
///   then counts from the screen's corner, not from the topbar's foot: a
///   frame at 10, 20 reads 10, 20 in the first and 10, 78 in the second.
/// - A GuiObject with no parent is sized from its offsets alone (Size
///   {0.5,10},{0.5,20} reads 10, 20), times its own UIScale, and sits at 0, 0
///   whatever its Position while it never had a parent, at its Position's
///   offset once it lost one. What it holds lays out in it.
/// - Text is not measured: TextBounds reads 0, 0 and TextFits false, and an
///   AutomaticSize label stays 0, 0.
fn with_unrooted_scratch<R>(f: impl FnOnce(&mut LayoutScratch) -> R) -> R {
    with_layout_scratch(|scratch| {
        scratch.measure_detached = true;
        scratch.unrooted = true;
        f(scratch)
    })
}

/// The pass a script read of `id` uses: the measuring pass when its GUI
/// tree hangs off the DataModel, else the pass for trees outside it.
fn read_pass<R: std::fmt::Debug>(ctx: &WorldRef, id: &str, f: impl Fn(&mut LayoutScratch) -> R) -> R {
    // A read makes the engine finish its pending layout first.
    layout_memory::pass(ctx, false);
    quiet_read_pass(ctx, id, f)
}

/// `read_pass` without counting as a layout of the engine's. The pass goes
/// on from what the passes before it found in the same tree and leaves
/// what it finds for the next (see `kept`).
fn quiet_read_pass<R: std::fmt::Debug>(
    ctx: &WorldRef,
    id: &str,
    f: impl Fn(&mut LayoutScratch) -> R,
) -> R {
    let mode = layout_cache_mode();
    let tree = if mode == LayoutCache::Off { None } else { kept::tree_of(ctx, id) };
    let rooted = match &tree {
        Some(tree) => {
            if mode == LayoutCache::Check && tree.rooted != gui_tree_is_rooted(ctx, id) {
                let rooted = tree.rooted;
                cache_differs(ctx, id, &format!("rooted {rooted}"), &format!("rooted {}", !rooted));
            }
            tree.rooted
        }
        None => gui_tree_is_rooted(ctx, id),
    };
    let run = |tree: Option<&kept::Tree>| {
        let pass = |scratch: &mut LayoutScratch| {
            if let Some(tree) = tree {
                kept::resume(scratch, tree);
            }
            let out = f(scratch);
            if let Some(tree) = tree {
                kept::keep(scratch, tree);
            }
            out
        };
        if rooted {
            with_measure_scratch(pass)
        } else {
            with_unrooted_scratch(pass)
        }
    };
    let out = run(tree.as_ref());
    if mode == LayoutCache::Check {
        // The same pass from nothing has to find the same.
        let fresh = run(None);
        // Maps print in no order of their own: compare the lines sorted.
        let lines = |value: &R| {
            let mut lines: Vec<String> = format!("{value:#?}").lines().map(str::to_owned).collect();
            lines.sort_unstable();
            lines
        };
        if lines(&out) != lines(&fresh) {
            cache_differs(ctx, id, &format!("{out:?}"), &format!("{fresh:?}"));
        }
    }
    out
}

/// `LayoutCache::Check` found a read of `id` that goes on from earlier ones
/// (`kept`) different from the same read from nothing (`fresh`).
fn cache_differs(ctx: &WorldRef, id: &str, kept: &str, fresh: &str) {
    let class = ctx.borrow().nodes.class_name(id).unwrap_or("?").to_owned();
    let message = format!("GUI layout cache differs for {class} {id}:\n  kept  {kept}\n  fresh {fresh}");
    #[cfg(test)]
    CACHE_DIFFERENCES.with(|all| all.borrow_mut().push(message.clone()));
    eprintln!("{message}");
}

/// How script reads use what earlier layout passes found (see `kept`):
/// `ROVE_GUI_LAYOUT_CACHE=0` lays every read out from nothing, `=check`
/// does both and reports any difference on stderr, and `=stats` reports
/// every 300 frames what was kept and what was dropped.
#[derive(Clone, Copy, PartialEq)]
enum LayoutCache {
    On,
    Off,
    Check,
}

#[cfg(test)]
thread_local! {
    /// A test's choice of `LayoutCache`, over the environment's.
    static CACHE_MODE_IN_TEST: Cell<Option<LayoutCache>> = const { Cell::new(None) };
    /// What `LayoutCache::Check` found different on this thread.
    static CACHE_DIFFERENCES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Runs `f` with every script read laid out twice, from what the reads
/// before it kept and from nothing (`LayoutCache::Check`), and returns with
/// its result each read where the two differed.
#[cfg(test)]
pub(super) fn checking_layout_cache<R>(f: impl FnOnce() -> R) -> (R, Vec<String>) {
    let before = CACHE_MODE_IN_TEST.with(|mode| mode.replace(Some(LayoutCache::Check)));
    CACHE_DIFFERENCES.with(|all| all.borrow_mut().clear());
    let out = f();
    CACHE_MODE_IN_TEST.with(|mode| mode.set(before));
    (out, CACHE_DIFFERENCES.with(|all| std::mem::take(&mut *all.borrow_mut())))
}

/// How many trees keep something of their layout, and how many boxes.
#[cfg(test)]
pub(super) fn kept_layout_counts() -> (usize, usize) {
    kept::counts()
}

fn layout_cache_mode() -> LayoutCache {
    #[cfg(test)]
    if let Some(mode) = CACHE_MODE_IN_TEST.with(Cell::get) {
        return mode;
    }
    static MODE: std::sync::OnceLock<LayoutCache> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("ROVE_GUI_LAYOUT_CACHE").as_deref() {
        Ok("0") => LayoutCache::Off,
        Ok("check") => LayoutCache::Check,
        _ => LayoutCache::On,
    })
}

/// Drops what layout passes left for later ones (see `kept`): something
/// layout reads changed that is no change to an instance.
pub(super) fn forget_kept_layout() {
    kept::forget();
}

/// Drops what layout passes left for the tree `id` is in.
pub(super) fn forget_kept_tree(ctx: &WorldRef, id: &str) {
    kept::forget_tree(ctx, id);
}

/// A frame went by (see `kept::frame`).
pub(super) fn kept_layout_frame(ctx: &WorldRef) {
    kept::frame(ctx);
}

/// `id` hangs off the DataModel: its ancestors end at `game`, not at an
/// unparented instance.
fn gui_tree_is_rooted(ctx: &WorldRef, id: &str) -> bool {
    rooted_in_world(&ctx.borrow(), id)
}

fn rooted_in_world(world: &world::World, id: &str) -> bool {
    let mut current = id.to_owned();
    for _ in 0..=MAX_DEPTH * 8 {
        match world.nodes.parent(&current).flatten() {
            Some(p) => current = p,
            None => return current != id && world.nodes.class_name(&current) == Some("DataModel"),
        }
    }
    false
}

/// A BillboardGui the engine can draw: one in Workspace, a PlayerGui or
/// CoreGui. One kept elsewhere (ReplicatedStorage, a ModuleScript) reads
/// AbsoluteSize 0, 0 on a real 0.751 client (23 Dec 2026), whatever its Size.
fn billboard_is_placed(world: &world::World, id: &str) -> bool {
    let mut next = world.nodes.parent(id).flatten();
    for _ in 0..=MAX_DEPTH {
        let Some(p) = next else { return false };
        if matches!(world.nodes.class_name(&p), Some("Workspace" | "PlayerGui" | "CoreGui")) {
            return true;
        }
        next = world.nodes.parent(&p).flatten();
    }
    false
}

fn with_layout_scratch<R>(f: impl FnOnce(&mut LayoutScratch) -> R) -> R {
    LAYOUT_SCRATCH.with(|cell| match cell.try_borrow_mut() {
        Ok(mut scratch) => {
            scratch.reset_for_pass();
            let out = f(&mut scratch);
            scratch.reset_for_pass();
            out
        }
        Err(_) => {
            let mut fallback = LayoutScratch::default();
            f(&mut fallback)
        }
    })
}

fn node_prop_in_node<T>(
    world: &world::World,
    id: &str,
    node: &world::Node,
    key: &str,
    parse: impl FnOnce(&Json) -> Option<T>,
) -> Option<T> {
    if let Some(v) = node.local_overrides.get(key) {
        return parse(v);
    }
    if let Some(projected) = &node.projected {
        if let Ok(Some(v)) = projected.property(key) {
            return parse(&v);
        }
        if node.received_creation_complete {
            return world::get_property_from_world(world, id, key)
                .ok()
                .and_then(|v| parse(&v));
        }
        return None;
    }
    node.properties.get(key).and_then(parse)
}

fn read_prop_parsed<T>(
    world: &world::World,
    id: &str,
    key: &str,
    parse: impl FnOnce(&Json) -> Option<T>,
) -> Option<T> {
    if let Some(styled) = world.styling.applied_value(world, id, key) {
        return parse(&styled);
    }
    if !world.nodes.is_materialized(id) {
        if let Some(projected) = world.nodes.projected(id) {
            if let Ok(Some(v)) = projected.property(key) {
                return parse(&v);
            }
            if projected.raw().record_field("received_creation_complete") == Some(Json::Bool(true)) {
                return world::get_property_from_world(world, id, key)
                    .ok()
                    .and_then(|v| parse(&v));
            }
            return None;
        }
    }
    world
        .nodes
        .with_node(id, |node| node_prop_in_node(world, id, node, key, parse))
        .flatten()
}

fn read_f64(ctx: &WorldRef, id: &str, key: &str, default: f64) -> f64 {
    let world = ctx.borrow();
    read_prop_parsed(&world, id, key, |v| v.as_f64().filter(|n| n.is_finite())).unwrap_or(default)
}

fn read_bool(ctx: &WorldRef, id: &str, key: &str, default: bool) -> bool {
    let world = ctx.borrow();
    read_prop_parsed(&world, id, key, Json::as_bool).unwrap_or(default)
}

fn read_enum(ctx: &WorldRef, id: &str, key: &str, default: i64) -> i64 {
    let world = ctx.borrow();
    read_prop_parsed(&world, id, key, enum_value).unwrap_or(default)
}

fn read_udim(ctx: &WorldRef, id: &str, key: &str, extent: f64, scale: f64) -> Option<f64> {
    let world = ctx.borrow();
    read_prop_parsed(&world, id, key, |v| udim(v, extent, scale))
}

/// `read_udim` with NaN and infinities carried through.
fn read_udim_any(ctx: &WorldRef, id: &str, key: &str, extent: f64, scale: f64) -> Option<f64> {
    let world = ctx.borrow();
    read_prop_parsed(&world, id, key, |v| udim_any(v, extent, scale))
}

/// A UIPadding's sides against a `w` by `h` container, `[left, right, top,
/// bottom]`. A NaN on the near side takes the whole extent and one on the
/// far side leaves the content no size: in a 200x100 frame at 10, -38 a
/// {1,0},{1,0} child reads 210, -38 0, 100 with PaddingLeft nan, 10, 62 200,
/// 0 with PaddingTop nan, and is not laid out at all (0, -58 0, 0) with
/// PaddingRight or PaddingBottom nan (real 0.751 client, 24 Dec 2026, probe
/// gui2).
fn padding_sides(ctx: &WorldRef, padding: &str, w: f64, h: f64, scale: f64) -> [f64; 4] {
    // Each side is a 32-bit float before it is taken off: PaddingLeft and
    // PaddingRight {0.6,0} in a 200 wide frame leave 40.0000153, not 40.
    let side = |name: &str, extent: f64| {
        f64::from(read_udim_any(ctx, padding, name, extent, scale).unwrap_or(0.) as f32)
    };
    let mut sides = [
        side("PaddingLeft", w),
        side("PaddingRight", w),
        side("PaddingTop", h),
        side("PaddingBottom", h),
    ];
    if sides[0].is_nan() {
        sides[0] = w;
    }
    if sides[2].is_nan() {
        sides[2] = h;
    }
    sides
}

/// What a UIPadding (`[left, right, top, bottom]`, see `padding_sides`)
/// leaves of `area`. Padding larger than the container does not empty it:
/// the content is the stretch between the two padded edges, whichever comes
/// first. In a 200x100 frame at 10, -38 a {1,0},{1,0} child reads 210, -38
/// 100, 100 with PaddingLeft 300, 10, 62 200, 50 with PaddingTop 150, 10, -88
/// 200, 50 with PaddingBottom 150 and -50, -38 60, 100 with PaddingRight 260;
/// a list in such a frame aligns inside that stretch (real 0.751 client, 24
/// Dec 2026, probes gui3 and gui4). A NaN far side leaves a NaN extent.
fn pad_area(area: &mut Box2, [left, right, top, bottom]: [f64; 4]) {
    let along = |start: &mut f64, extent: &mut f64, near: f64, far: f64| {
        let rest = *extent - near - far;
        *start += near;
        if rest < 0. {
            *start += rest;
            *extent = -rest;
        } else {
            *extent = rest;
        }
    };
    along(&mut area.x, &mut area.w, left, right);
    along(&mut area.y, &mut area.h, top, bottom);
}

fn read_vec2(ctx: &WorldRef, id: &str, key: &str) -> Option<[f64; 2]> {
    let world = ctx.borrow();
    read_prop_parsed(&world, id, key, vector2)
}

fn read_gui_object_props(world: &world::World, id: &str) -> GuiObjectLayoutProps {
    let mut props = read_unstyled_gui_object_props(world, id);
    // Styles (StyleRule) apply to properties still at their defaults.
    let styled = |key: &str| world.styling.applied_value(world, id, key);
    if let Some(v) = styled("Size").as_ref().and_then(udim2_any) {
        props.size = Some(v);
    }
    if let Some(v) = styled("Position").as_ref().and_then(udim2_any) {
        props.position = Some(v);
    }
    if let Some(v) = styled("AnchorPoint").as_ref().and_then(vector2_any) {
        props.anchor = v;
    }
    let number = |key: &str| styled(key).and_then(|v| v.as_f64().filter(|n| n.is_finite()));
    if let Some(v) = number("Rotation") {
        props.rotation = v;
    }
    if let Some(v) = styled("SizeConstraint").as_ref().and_then(enum_value) {
        props.size_constraint = v;
    }
    if let Some(v) = styled("AutomaticSize").as_ref().and_then(enum_value) {
        props.automatic_size = v;
    }
    if let Some(v) = styled("Visible").and_then(|v| v.as_bool()) {
        props.visible = v;
    }
    if let Some(v) = number("ZIndex") {
        props.z_index = v.floor() as i64;
    }
    if let Some(v) = styled("ClipsDescendants").and_then(|v| v.as_bool()) {
        props.clips_descendants = v;
    }
    if let Some(v) = number("LayoutOrder") {
        props.layout_order = v;
    }
    props
}

fn read_unstyled_gui_object_props(world: &world::World, id: &str) -> GuiObjectLayoutProps {
    let clips_default = matches!(world.nodes.class_name(id), Some("ScrollingFrame" | "CanvasGroup"));
    if !world.nodes.is_materialized(id) {
        if let Some(projected) = world.nodes.projected(id) {
            let raw = projected.raw();
            let complete = raw.record_field("received_creation_complete") == Some(Json::Bool(true));
            let get_udim2_gui = |key: &str| -> Option<([f64; 2], [f64; 2])> {
                if raw.has_property(key) {
                    return projected.property(key).ok().flatten().and_then(|v| udim2_any(&v));
                }
                Some(([0., 0.], [0., 0.]))
            };
            let get_f64 = |key: &str, default: f64| -> f64 {
                if raw.has_property(key) {
                    return raw.property_f64(key).filter(|n| n.is_finite()).unwrap_or(default);
                }
                if complete {
                    return world::get_property_from_world(world, id, key)
                        .ok()
                        .and_then(|v| v.as_f64().filter(|n| n.is_finite()))
                        .unwrap_or(default);
                }
                default
            };
            let get_bool = |key: &str, default: bool| -> bool {
                if raw.has_property(key) {
                    return raw.property_bool(key).unwrap_or(default);
                }
                if complete {
                    return world::get_property_from_world(world, id, key)
                        .ok()
                        .and_then(|v| v.as_bool())
                        .unwrap_or(default);
                }
                default
            };
            let get_enum = |key: &str, default: i64| -> i64 {
                if raw.has_property(key) {
                    return raw
                        .property_i64(key)
                        .or_else(|| projected.property(key).ok().flatten().and_then(|v| enum_value(&v)))
                        .unwrap_or(default);
                }
                if complete {
                    return world::get_property_from_world(world, id, key)
                        .ok()
                        .and_then(|v| enum_value(&v))
                        .unwrap_or(default);
                }
                default
            };
            let anchor = if raw.has_property("AnchorPoint") {
                raw.property_vec2("AnchorPoint")
                    .filter(|v| v.iter().all(|n| n.is_finite()))
                    .unwrap_or([0.; 2])
            } else {
                [0.; 2]
            };
            return GuiObjectLayoutProps {
                size: get_udim2_gui("Size"),
                position: get_udim2_gui("Position"),
                anchor,
                rotation: get_f64("Rotation", 0.),
                size_constraint: get_enum("SizeConstraint", 0),
                automatic_size: get_enum("AutomaticSize", 0),
                visible: get_bool("Visible", true),
                z_index: get_f64("ZIndex", 1.).floor() as i64,
                clips_descendants: get_bool("ClipsDescendants", clips_default),
                layout_order: get_f64("LayoutOrder", 0.),
            };
        }
    }
    world
        .nodes
        .with_node(id, |node| {
            let get_udim2_gui = |key: &str| -> Option<([f64; 2], [f64; 2])> {
                if let Some(v) = node.local_overrides.get(key) {
                    return udim2_any(v);
                }
                if let Some(projected) = &node.projected {
                    if projected.raw().has_property(key) {
                        return projected.property(key).ok().flatten().and_then(|v| udim2_any(&v));
                    }
                    return Some(([0., 0.], [0., 0.]));
                }
                match node.properties.get(key) {
                    Some(v) => udim2_any(v),
                    None => Some(([0., 0.], [0., 0.])),
                }
            };
            GuiObjectLayoutProps {
                size: get_udim2_gui("Size"),
                position: get_udim2_gui("Position"),
                anchor: node_prop_in_node(world, id, node, "AnchorPoint", vector2_any)
                    .unwrap_or([0.; 2]),
                rotation: node_prop_in_node(world, id, node, "Rotation", |v| {
                    v.as_f64().filter(|n| n.is_finite())
                })
                .unwrap_or(0.),
                size_constraint: node_prop_in_node(world, id, node, "SizeConstraint", enum_value)
                    .unwrap_or(0),
                automatic_size: node_prop_in_node(world, id, node, "AutomaticSize", enum_value)
                    .unwrap_or(0),
                visible: node_prop_in_node(world, id, node, "Visible", Json::as_bool)
                    .unwrap_or(true),
                z_index: node_prop_in_node(world, id, node, "ZIndex", |v| {
                    v.as_f64().filter(|n| n.is_finite())
                })
                .unwrap_or(1.)
                .floor() as i64,
                clips_descendants: node_prop_in_node(
                    world,
                    id,
                    node,
                    "ClipsDescendants",
                    Json::as_bool,
                )
                .unwrap_or(clips_default),
                layout_order: node_prop_in_node(world, id, node, "LayoutOrder", |v| {
                    v.as_f64().filter(|n| n.is_finite())
                })
                .unwrap_or(0.),
            }
        })
        .unwrap_or(GuiObjectLayoutProps {
            size: None,
            position: None,
            anchor: [0.; 2],
            rotation: 0.,
            size_constraint: 0,
            automatic_size: 0,
            visible: true,
            z_index: 1,
            clips_descendants: false,
            layout_order: 0.,
        })
}

fn read_ui_scale_value(world: &world::World, id: &str) -> f64 {
    if !world.nodes.is_materialized(id) {
        if let Some(projected) = world.nodes.projected(id) {
            let raw = projected.raw();
            if raw.has_property("Scale") {
                return raw.property_f64("Scale").unwrap_or_else(|| {
                    projected
                        .property("Scale")
                        .ok()
                        .flatten()
                        .and_then(|v| number_or_inf(&v))
                        .unwrap_or(f64::NAN)
                });
            }
            if raw.record_field("received_creation_complete") == Some(Json::Bool(true)) {
                return world::get_property_from_world(world, id, "Scale")
                    .ok()
                    .and_then(|v| number_or_inf(&v))
                    .unwrap_or(1.0);
            }
            return 1.0;
        }
    }
    world
        .nodes
        .with_node(id, |node| {
            node_prop_in_node(world, id, node, "Scale", |v| {
                number_or_inf(v).or(Some(f64::NAN))
            })
        })
        .flatten()
        .unwrap_or(1.0)
}

fn read_ui_size_constraint_mod(world: &world::World, id: &str) -> UiSizeConstraintMod {
    if !world.nodes.is_materialized(id) {
        if let Some(projected) = world.nodes.projected(id) {
            let raw = projected.raw();
            let complete = raw.record_field("received_creation_complete") == Some(Json::Bool(true));
            let get_vec2 = |key: &str, default: [f64; 2]| -> [f64; 2] {
                if raw.has_property(key) {
                    return raw
                        .property_vec2(key)
                        .or_else(|| {
                            projected
                                .property(key)
                                .ok()
                                .flatten()
                                .and_then(|v| vector2_any(&v))
                        })
                        .unwrap_or(default);
                }
                if complete {
                    return world::get_property_from_world(world, id, key)
                        .ok()
                        .and_then(|v| vector2_any(&v))
                        .unwrap_or(default);
                }
                default
            };
            return UiSizeConstraintMod {
                raw_min: get_vec2("MinSize", [0.0, 0.0]),
                raw_max: get_vec2("MaxSize", [f64::INFINITY, f64::INFINITY]),
            };
        }
    }
    world
        .nodes
        .with_node(id, |node| UiSizeConstraintMod {
            raw_min: node_prop_in_node(world, id, node, "MinSize", vector2_any)
                .unwrap_or([0.0, 0.0]),
            raw_max: node_prop_in_node(world, id, node, "MaxSize", vector2_any)
                .unwrap_or([f64::INFINITY, f64::INFINITY]),
        })
        .unwrap_or(UiSizeConstraintMod {
            raw_min: [0.0, 0.0],
            raw_max: [f64::INFINITY, f64::INFINITY],
        })
}

fn read_ui_aspect_ratio_mod(world: &world::World, id: &str) -> UiAspectRatioMod {
    if !world.nodes.is_materialized(id) {
        if let Some(projected) = world.nodes.projected(id) {
            let raw = projected.raw();
            let complete = raw.record_field("received_creation_complete") == Some(Json::Bool(true));
            let ratio = if raw.has_property("AspectRatio") {
                raw.property_f64("AspectRatio").unwrap_or_else(|| {
                    projected
                        .property("AspectRatio")
                        .ok()
                        .flatten()
                        .and_then(|v| number_or_inf(&v))
                        .unwrap_or(f64::NAN)
                })
            } else if complete {
                world::get_property_from_world(world, id, "AspectRatio")
                    .ok()
                    .and_then(|v| number_or_inf(&v))
                    .unwrap_or(1.0)
            } else {
                1.0
            };
            let get_enum = |key: &str, default: i64| -> i64 {
                if raw.has_property(key) {
                    return raw
                        .property_i64(key)
                        .or_else(|| {
                            projected
                                .property(key)
                                .ok()
                                .flatten()
                                .and_then(|v| enum_value(&v))
                        })
                        .unwrap_or(default);
                }
                if complete {
                    return world::get_property_from_world(world, id, key)
                        .ok()
                        .and_then(|v| enum_value(&v))
                        .unwrap_or(default);
                }
                default
            };
            return UiAspectRatioMod {
                ratio,
                aspect_type: get_enum("AspectType", 0),
                dominant_axis: get_enum("DominantAxis", 0),
            };
        }
    }
    world
        .nodes
        .with_node(id, |node| UiAspectRatioMod {
            ratio: node_prop_in_node(world, id, node, "AspectRatio", |v| {
                number_or_inf(v).or(Some(f64::NAN))
            })
            .unwrap_or(1.0),
            aspect_type: node_prop_in_node(world, id, node, "AspectType", enum_value).unwrap_or(0),
            dominant_axis: node_prop_in_node(world, id, node, "DominantAxis", enum_value)
                .unwrap_or(0),
        })
        .unwrap_or(UiAspectRatioMod {
            ratio: 1.0,
            aspect_type: 0,
            dominant_axis: 0,
        })
}
fn text_size_constraint_bounds(ctx: &WorldRef, id: &str, scaled: bool) -> (f64, f64) {
    let (mut minimum, mut maximum) = (1.0_f64, if scaled { 100.0_f64 } else { 1000.0_f64 });
    if let Some(constraint) = component(ctx, id, "UITextSizeConstraint") {
        minimum = read_f64(ctx, &constraint, "MinTextSize", 1.0).clamp(1.0, 1000.0);
        maximum = read_f64(ctx, &constraint, "MaxTextSize", 100.0)
            .clamp(1.0, 1000.0)
            .max(minimum);
    }
    (minimum, maximum)
}
fn enum_value(v: &Json) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.get("$enum")?.get("value")?.as_i64())
}
fn scrolling_axes(v: &Json) -> (bool, bool) {
    match v
        .get("$enum")
        .and_then(|e| e.get("name"))
        .and_then(Json::as_str)
    {
        Some("X") => (true, false),
        Some("Y") => (false, true),
        Some("XY") => (true, true),
        _ => match enum_value(v).unwrap_or(4) {
            1 => (true, false),
            2 => (false, true),
            4 => (true, true),
            0 => (true, false),
            _ => (true, true),
        },
    }
}
fn decode_entities(input: &str) -> std::borrow::Cow<'_, str> {
    if !input.contains('&') {
        return std::borrow::Cow::Borrowed(input);
    }
    std::borrow::Cow::Owned(
        input
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&"),
    )
}
fn rich_text(source: &str) -> Option<(String, Json)> {
    parse_markup(source, true, false)
}

/// The runs a text object is laid out in. Unlike what is handed on to be
/// drawn, these are bounded only by what a text property holds.
fn layout_runs(source: &str) -> Option<(String, Json)> {
    parse_markup(source, true, true)
}

/// ContentText is not limited by the preview frame's byte/run budgets.
/// Parse exactly the same tags without constructing a JSON run per span.
pub(super) fn content_text(text: Json, rich: bool) -> Json {
    if rich {
        if let Some(source) = text.as_str().filter(|s| s.contains(['<', '&'])) {
            if let Some((plain, _)) = parse_markup(source, false, false) {
                return Json::String(plain);
            }
        }
    }
    text
}

fn parse_markup(source: &str, styled: bool, whole: bool) -> Option<(String, Json)> {
    use crate::engine_services::{MAX_MEASURED_TEXT_BYTES, MAX_MEASURED_TEXT_RUNS};
    let (most_bytes, most_runs) = if whole { (MAX_MEASURED_TEXT_BYTES, MAX_MEASURED_TEXT_RUNS) } else { (4096, 128) };
    if styled && source.len() > most_bytes {
        return None;
    }
    let mut text = String::with_capacity(source.len());
    let mut runs: Vec<Json> = Vec::new();
    let mut styles: Vec<(String, Json, u8)> = vec![(String::new(), json!({}), 0)];
    let mut pos = 0;
    while pos < source.len() {
        if source.as_bytes()[pos] == b'<' {
            if let Some(comment) = source[pos..].strip_prefix("<!--") {
                pos += 4 + comment.find("-->")? + 3;
                continue;
            }
            let end = source[pos..].find('>')? + pos;
            let raw = source[pos + 1..end].trim();
            if raw == "br/" || raw == "br /" {
                append_cased(
                    &mut text,
                    styled.then_some(&mut runs),
                    "\n",
                    &styles.last()?.1,
                    styles.last()?.2,
                    None,
                );
                pos = end + 1;
                continue;
            }
            if let Some(tag) = raw.strip_prefix('/') {
                if styles.len() <= 1 || styles.last()?.0 != tag {
                    return None;
                }
                styles.pop();
                pos = end + 1;
                continue;
            }
            let split = raw.find(char::is_whitespace).unwrap_or(raw.len());
            let tag = &raw[..split];
            if !matches!(
                tag,
                "b" | "i"
                    | "u"
                    | "s"
                    | "font"
                    | "stroke"
                    | "mark"
                    | "uppercase"
                    | "uc"
                    | "smallcaps"
                    | "sc"
                    | "lowercase"
                    | "lc"
                    | "a"
            ) {
                // A tag with a name of its own styles nothing and takes
                // nothing from the text: "<zz>Hi</zz>" reads ContentText "Hi"
                // and 11, 14, as "Hi" does (real 0.751 client, 24 Dec 2026,
                // probe gui13).
                if tag.is_empty() || !tag.chars().all(|c| c.is_ascii_alphanumeric()) {
                    return None;
                }
                let (_, style, casing) = styles.last()?.clone();
                styles.push((tag.into(), style, casing));
                if styles.len() > 33 {
                    return None;
                }
                pos = end + 1;
                continue;
            }
            let mut style = styles.last()?.1.clone();
            let mut casing = styles.last()?.2;
            match tag {
                "b" => {
                    style["weight"] = json!(style
                        .get("weight")
                        .and_then(Json::as_u64)
                        .unwrap_or(400)
                        .max(700));
                }
                "i" => style["style"] = json!(1),
                "u" => style["underline"] = json!(true),
                "s" => style["strike"] = json!(true),
                "mark" => {
                    style["mark"] = json!([255, 255, 0]);
                    style["markTransparency"] = json!(0)
                }
                "stroke" => {
                    style["stroke"] = json!({"color":[0,0,0],"thickness":1,"transparency":0,"joins":"round","sizing":"fixed"})
                }
                "uppercase" | "uc" => casing = 1,
                "smallcaps" | "sc" => casing = 2,
                "lowercase" | "lc" => casing = 3,
                // 0.751 (sub_1025FEDDC) parses <a href=...> links; the text
                // inside keeps the surrounding style.
                _ => {}
            }
            if matches!(tag, "font" | "stroke" | "mark")
                && !parse_rich_attributes(&raw[split..], tag, &mut style)
            {
                return None;
            }
            styles.push((tag.into(), style, casing));
            if styles.len() > 33 {
                return None;
            }
            pos = end + 1;
            continue;
        }
        let end = source[pos..]
            .find('<')
            .map(|n| pos + n)
            .unwrap_or(source.len());
        if end <= pos {
            return None;
        }
        let decoded = decode_entities(&source[pos..end]);
        // ContentText keeps the letters as they were written: "<uc>Hi</uc>"
        // reads "Hi" (real 0.751 client, 24 Dec 2026, probe gui13).
        let casing = if styled { styles.last()?.2 } else { 0 };
        append_cased(
            &mut text,
            styled.then_some(&mut runs),
            &decoded,
            &styles.last()?.1,
            casing,
            None,
        );
        pos = end;
    }
    if styles.len() != 1 {
        return None;
    }
    if !styled {
        return Some((text, Json::Null));
    }
    if text.len() > most_bytes || runs.len() > most_runs {
        return None;
    }
    let runs = Json::Array(runs);
    if !whole && crate::render_projection::bounded_json_byte_len(&runs, 12 * 1024).is_err() {
        return None;
    }
    Some((text, runs))
}

pub(crate) fn parse_rich_text(source: &str) -> Option<(String, Json)> {
    rich_text(source)
}

fn append_run(runs: &mut Vec<Json>, text: &str, style: Json) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = runs.last_mut() {
        if last.get("style") == Some(&style) {
            if let Some(Json::String(t)) = last.get_mut("text") {
                t.push_str(text);
                return;
            }
        }
    }
    runs.push(json!({"text":text,"style":style}));
}
fn append_cased(
    plain: &mut String,
    runs: Option<&mut Vec<Json>>,
    source: &str,
    style: &Json,
    casing: u8,
    previous: Option<bool>,
) {
    if casing == 3 {
        let lower: String = source.chars().flat_map(char::to_lowercase).collect();
        plain.push_str(&lower);
        if let Some(runs) = runs {
            append_run(runs, &lower, style.clone());
        }
        return;
    }
    let Some(runs) = runs else {
        if casing == 0 {
            plain.push_str(source);
        } else {
            plain.extend(source.chars().flat_map(char::to_uppercase));
        }
        return;
    };
    if casing == 0 {
        plain.push_str(source);
        append_run(runs, source, style.clone());
        return;
    }
    let mut prev = previous.unwrap_or(false);
    let mut segment = String::new();
    let mut segment_small = prev;
    let mut flush = |segment: &mut String, small: bool| {
        if !segment.is_empty() {
            let mut selected = style.clone();
            if small {
                selected["sizeScale"] = json!(0.8)
            }
            plain.push_str(segment);
            append_run(runs, segment, selected);
            segment.clear();
        }
    };
    for ch in source.chars() {
        let upper: String = ch.to_uppercase().collect();
        let combining = matches!(ch as u32,0x0300..=0x036f|0x1ab0..=0x1aff|0x1dc0..=0x1dff|0x20d0..=0x20ff|0xfe20..=0xfe2f);
        let small = casing == 2
            && if combining {
                prev
            } else {
                upper != ch.to_string()
            };
        if casing == 2 && small != segment_small {
            flush(&mut segment, segment_small);
            segment_small = small;
        }
        if casing == 2 {
            prev = small
        }
        segment.push_str(&upper);
    }
    flush(&mut segment, segment_small);
}
fn parse_rich_attributes(input: &str, tag: &str, style: &mut Json) -> bool {
    let mut rest = input.trim();
    let mut seen = HashSet::new();
    while !rest.is_empty() {
        let Some(eq) = rest.find('=') else {
            return false;
        };
        let key = rest[..eq].trim();
        if key.is_empty() || !seen.insert(key) {
            return false;
        }
        rest = rest[eq + 1..].trim_start();
        let Some(quote) = rest.chars().next().filter(|ch| *ch == '"' || *ch == '\'') else {
            return false;
        };
        let Some(tail) = rest.strip_prefix(quote) else {
            return false;
        };
        let Some(end) = tail.find(quote) else {
            return false;
        };
        let value = &tail[..end];
        rest = tail[end + 1..].trim_start();
        let key = match (tag, key) {
            ("stroke", "th") => "thickness",
            ("stroke", "tr") => "transparency",
            _ => key,
        };
        match (tag, key) {
            ("font", "color") | ("mark", "color") | ("stroke", "color") => {
                let Some(rgb) = parse_hex_color(value) else {
                    return false;
                };
                if tag == "stroke" {
                    style["stroke"]["color"] = json!(rgb)
                } else if tag == "mark" {
                    style["mark"] = json!(rgb)
                } else {
                    style["color"] = json!(rgb)
                }
            }
            ("font", "size") => {
                let Ok(n) = value.parse::<f64>() else {
                    return false;
                };
                if !(1.0..=1000.).contains(&n) {
                    return false;
                }
                style["size"] = json!(n)
            }
            ("font", "weight") => {
                let parsed = value
                    .parse::<u16>()
                    .ok()
                    .filter(|n| (100..=900).contains(n) && n % 100 == 0);
                let named = match value.to_ascii_lowercase().as_str() {
                    "thin" => Some(100),
                    "extralight" => Some(200),
                    "light" => Some(300),
                    "regular" => Some(400),
                    "medium" => Some(500),
                    "semibold" => Some(600),
                    "bold" => Some(700),
                    "extrabold" => Some(800),
                    "heavy" => Some(900),
                    _ => None,
                };
                let Some(n) = parsed.or(named) else {
                    return false;
                };
                style["weight"] = json!(n)
            }
            ("font", "family") => {
                if value.len() > 512
                    || !(value.starts_with("rbxasset://fonts/families/")
                        || value.starts_with("rbxassetid://"))
                {
                    return false;
                }
                style["family"] = json!(value)
            }
            ("font" | "mark" | "stroke", "transparency") => {
                let Ok(n) = value.parse::<f64>() else {
                    return false;
                };
                if !(0.0..=1.).contains(&n) {
                    return false;
                }
                if tag == "stroke" {
                    style["stroke"]["transparency"] = json!(n)
                } else if tag == "mark" {
                    style["markTransparency"] = json!(n)
                } else {
                    style["transparency"] = json!(n)
                }
            }
            ("stroke", "thickness") => {
                let Ok(n) = value.parse::<f64>() else {
                    return false;
                };
                if !(0.0..=1000.).contains(&n) {
                    return false;
                }
                style["stroke"]["thickness"] = json!(n)
            }
            ("stroke", "joins") if matches!(value, "round" | "bevel" | "miter") => {
                style["stroke"]["joins"] = json!(value)
            }
            ("stroke", "sizing") if matches!(value, "fixed" | "scaled") => {
                style["stroke"]["sizing"] = json!(value)
            }
            _ => return false,
        }
    }
    true
}
fn parse_hex_color(s: &str) -> Option<[u8; 3]> {
    if s.len() != 7 || !s.starts_with('#') {
        return None;
    }
    Some([
        u8::from_str_radix(&s[1..3], 16).ok()?,
        u8::from_str_radix(&s[3..5], 16).ok()?,
        u8::from_str_radix(&s[5..7], 16).ok()?,
    ])
}
fn increment(frame: &mut Json, key: &str) {
    let value = frame.get(key).and_then(Json::as_u64).unwrap_or(0);
    frame[key] = json!(value + 1);
}
fn parent(ctx: &WorldRef, id: &str) -> Option<String> {
    ctx.borrow().nodes.parent(id).flatten()
}
fn local_player(ctx: &WorldRef) -> Option<String> {
    ctx.borrow()
        .snapshot
        .get("local_player")
        .and_then(Json::as_str)
        .map(ToOwned::to_owned)
}
/// Class of a node without expanding a lazy shared record.
fn class(ctx: &WorldRef, id: &str) -> String {
    ctx.borrow()
        .nodes
        .class_name(id)
        .map(str::to_owned)
        .unwrap_or_default()
}
fn class_is(ctx: &WorldRef, id: &str, expected: &str) -> bool {
    ctx.borrow().nodes.class_name(id) == Some(expected)
}
fn header_name_string(ctx: &WorldRef, id: &str) -> String {
    ctx.borrow()
        .nodes
        .header_name(id)
        .map(std::borrow::Cow::into_owned)
        .unwrap_or_default()
}
fn fast_is_gui_object(ctx: &WorldRef, id: &str) -> bool {
    let known = ctx.borrow().nodes.class_name(id).map(|cls| match cls {
        "Frame" | "ScrollingFrame" | "TextLabel" | "TextButton" | "TextBox" | "ImageLabel"
        | "ImageButton" | "ViewportFrame" | "CanvasGroup" | "VideoFrame" | "GuiObject"
        | "GuiButton" => Some(true),
        "UIListLayout" | "UIGridLayout" | "UIPageLayout" | "UITableLayout" | "UIPadding"
        | "UIScale" | "UICorner" | "UIStroke" | "UISizeConstraint"
        | "UIAspectRatioConstraint" | "UITextSizeConstraint" | "UIFlexItem" | "ScreenGui"
        | "PlayerGui" | "CoreGui" | "Folder" | "Part" | "Model" => Some(false),
        _ => None,
    });
    match known.flatten() {
        Some(v) => v,
        None => world::is_a(ctx, id, "GuiObject"),
    }
}
fn shared_id_for(ctx: &WorldRef, id: &str) -> Arc<str> {
    ctx.borrow()
        .nodes
        .shared_id(id)
        .unwrap_or_else(|| Arc::from(id))
}
fn ensure_gui_props(
    ctx: &WorldRef,
    id: &str,
    shared_id: &Arc<str>,
    scratch: &mut LayoutScratch,
) -> GuiObjectLayoutProps {
    if let Some(p) = scratch.props.get(shared_id.as_ref()) {
        return *p;
    }
    let p = {
        let world = ctx.borrow();
        read_gui_object_props(&world, id)
    };
    if scratch.keeping {
        scratch.seen.push(Arc::clone(shared_id));
    }
    scratch.props.insert(Arc::clone(shared_id), p);
    p
}
/// An object takes the Scale of its first UIScale child and no other: with
/// Scale 2 then 3 under a 100x50 frame real 0.751 reads 200, 100; with 3 then
/// 2 it reads 300, 150, and 200, 100 once the first is destroyed; the same
/// holds under a ScreenGui (24 Dec 2026, probes gui1 and gui2).
fn apply_scale_factor(mods: &mut NodeModifiers, factor: f64) {
    if mods.has_ui_scale {
        return;
    }
    mods.has_ui_scale = true;
    mods.ui_scale = if factor.is_finite() && factor >= 0.0 { factor } else { f64::NAN };
}
fn ensure_modifiers(ctx: &WorldRef, id: &str, shared_id: &Arc<str>, scratch: &mut LayoutScratch) {
    if scratch.modifiers.contains_key(shared_id.as_ref()) {
        return;
    }
    let raw_children = {
        let world = ctx.borrow();
        world.live_children(id)
    };
    let mut mods = NodeModifiers::default();
    let start = scratch.gui_children_arena.len() as u32;
    if scratch.keeping {
        scratch.seen.push(Arc::clone(shared_id));
    }
    for child in raw_children {
        let child_shared = shared_id_for(ctx, &child);
        if scratch.keeping && kept::is_read_of(&ctx.borrow(), &child) {
            scratch.seen.push(Arc::clone(&child_shared));
        }
        let child_cls_opt = {
            let world = ctx.borrow();
            world.nodes.class_name(&child).map(|s| match s {
                "UIScale" => 1u8,
                "UISizeConstraint" => 2,
                "UIAspectRatioConstraint" => 3,
                "UITextSizeConstraint" => 4,
                "UIPadding" => 5,
                "UIListLayout" => 6,
                "UIGridLayout" => 7,
                "UIFlexItem" => 8,
                "Frame" | "ScrollingFrame" | "TextLabel" | "TextButton" | "TextBox"
                | "ImageLabel" | "ImageButton" | "ViewportFrame" | "CanvasGroup"
                | "VideoFrame" => 9,
                "UICorner" | "UIStroke" | "UIGradient" => 10,
                "UIPageLayout" => 11,
                "UITableLayout" => 12,
                _ => 0,
            })
        };
        match child_cls_opt {
            Some(1) => {
                let s = {
                    let world = ctx.borrow();
                    read_ui_scale_value(&world, &child)
                };
                apply_scale_factor(&mut mods, s);
            }
            Some(2) => {
                if mods.size_constraint.is_none() {
                    let sc = {
                        let world = ctx.borrow();
                        read_ui_size_constraint_mod(&world, &child)
                    };
                    mods.size_constraint = Some(sc);
                }
            }
            Some(3) => {
                if mods.aspect_constraint.is_none() {
                    let ar = {
                        let world = ctx.borrow();
                        read_ui_aspect_ratio_mod(&world, &child)
                    };
                    mods.aspect_constraint = Some(ar);
                }
            }
            Some(4) => {
                if mods.text_size_constraint.is_none() {
                    mods.text_size_constraint = Some(child_shared);
                }
            }
            Some(5) => {
                if mods.padding.is_none() {
                    mods.padding = Some(child_shared);
                }
            }
            Some(6) => {
                if !mods.arranges() {
                    mods.list_layout = Some(child_shared);
                }
            }
            Some(7) => {
                if !mods.arranges() {
                    mods.grid_layout = Some(child_shared);
                }
            }
            Some(8) => {
                if mods.flex_item.is_none() {
                    mods.flex_item = Some(child_shared);
                }
            }
            Some(9) => {
                scratch.gui_children_arena.push(child_shared);
            }
            Some(10) => {}
            Some(11) => {
                if !mods.arranges() {
                    mods.page_layout = Some(child_shared);
                }
            }
            Some(12) => {
                if !mods.arranges() {
                    mods.table_layout = Some(child_shared);
                }
            }
            _ => {
                if fast_is_gui_object(ctx, &child) {
                    scratch.gui_children_arena.push(child_shared.clone());
                }
                if world::is_a(ctx, &child, "UIScale") {
                    let s = {
                        let world = ctx.borrow();
                        read_ui_scale_value(&world, &child)
                    };
                    apply_scale_factor(&mut mods, s);
                }
                if mods.size_constraint.is_none() && world::is_a(ctx, &child, "UISizeConstraint") {
                    let sc = {
                        let world = ctx.borrow();
                        read_ui_size_constraint_mod(&world, &child)
                    };
                    mods.size_constraint = Some(sc);
                }
                if mods.aspect_constraint.is_none()
                    && world::is_a(ctx, &child, "UIAspectRatioConstraint")
                {
                    let ar = {
                        let world = ctx.borrow();
                        read_ui_aspect_ratio_mod(&world, &child)
                    };
                    mods.aspect_constraint = Some(ar);
                }
                if mods.text_size_constraint.is_none()
                    && world::is_a(ctx, &child, "UITextSizeConstraint")
                {
                    mods.text_size_constraint = Some(child_shared.clone());
                }
                if mods.padding.is_none() && world::is_a(ctx, &child, "UIPadding") {
                    mods.padding = Some(child_shared.clone());
                }
                if !mods.arranges() {
                    if world::is_a(ctx, &child, "UIGridLayout") {
                        mods.grid_layout = Some(child_shared.clone());
                    } else if world::is_a(ctx, &child, "UIListLayout") {
                        mods.list_layout = Some(child_shared.clone());
                    } else if world::is_a(ctx, &child, "UIPageLayout") {
                        mods.page_layout = Some(child_shared.clone());
                    } else if world::is_a(ctx, &child, "UITableLayout") {
                        mods.table_layout = Some(child_shared.clone());
                    }
                }
                if mods.flex_item.is_none() && world::is_a(ctx, &child, "UIFlexItem") {
                    mods.flex_item = Some(child_shared.clone());
                }
                if mods.unsupported_constraint.is_none() && world::is_a(ctx, &child, "UIConstraint")
                {
                    let c = class(ctx, &child);
                    if !matches!(
                        c.as_str(),
                        "UISizeConstraint" | "UIAspectRatioConstraint" | "UITextSizeConstraint"
                    ) {
                        mods.unsupported_constraint = Some(c.into_boxed_str());
                    }
                }
            }
        }
    }
    let end = scratch.gui_children_arena.len() as u32;
    mods.gui_children_range = (start, end);
    scratch.modifiers.insert(Arc::clone(shared_id), mods);
}
fn component(ctx: &WorldRef, id: &str, wanted: &str) -> Option<String> {
    world::children(ctx, id)
        .into_iter()
        .find(|child| world::is_a(ctx, child, wanted))
}
/// The factor text is laid out at for a box's accumulated UIScale. Text
/// under a UIScale is laid out at TextSize times the scale, in screen
/// pixels: "Hello" at 14 in SourceSans reads TextBounds 26, 14, and 39, 21 at
/// Scale 1.5, 51, 28 at 2, 75, 42 at 3 and 14, 7 at 0.5, exactly what TextSize
/// 21, 28, 42 and 7 read (real 0.751 client, 24 Dec 2026, probe gui2).
fn text_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0. {
        scale
    } else {
        1.
    }
}

/// Measured text per object across layout passes. Each AbsoluteSize read
/// lays the tree out again, and an AutomaticSize list measures every label
/// in it each time (about 5 ms a read in Adopt Me's settings menu). An entry
/// lives until its object is written, as the world's sync log reports.
struct TextMemo {
    world: usize,
    cursor: (u64, u64),
    entries: HashMap<Arc<str>, Vec<([u64; 6], [f64; 2])>>,
}

thread_local! {
    static TEXT_MEMO: RefCell<Option<TextMemo>> = const { RefCell::new(None) };
}

/// `max_height` keeps the lines that fit in it (at least one), as a label's
/// TextBounds does; `None` measures every line. `whole_words` keeps a word
/// wider than `width` on one line instead of breaking it, so the bounds come
/// out wider than `width` (how TextScaled tells that a size is too big).
fn text_measure_at_size(
    ctx: &WorldRef,
    id: &str,
    width: f64,
    size: Option<f64>,
    max_height: Option<f64>,
    whole_words: bool,
    run_bounds: Option<[f64; 2]>,
) -> Result<[f64; 2], String> {
    let key = [
        width.to_bits(),
        size.map_or(u64::MAX, f64::to_bits),
        max_height.map_or(u64::MAX, f64::to_bits),
        u64::from(whole_words),
        run_bounds.map_or(u64::MAX, |bounds| bounds[0].to_bits()),
        run_bounds.map_or(u64::MAX, |bounds| bounds[1].to_bits()),
    ];
    let world_key = Rc::as_ptr(ctx) as usize;
    // Style rules can restyle an object without writing it: no memo then.
    let memo_ok = {
        let world = ctx.borrow();
        world.nodes.class_count(&["StyleRule", "StyleSheet"]) == 0
    };
    if memo_ok {
        let hit = TEXT_MEMO.with(|cell| {
            let world = ctx.borrow();
            let mut slot = cell.borrow_mut();
            let now = world.nodes.sync_cursor();
            match slot.as_mut().filter(|memo| memo.world == world_key) {
                Some(memo) => {
                    if memo.cursor != now {
                        let entries = &mut memo.entries;
                        if !world.nodes.changes_since(memo.cursor, |changed| {
                            entries.remove(changed);
                        }) {
                            entries.clear();
                        }
                        memo.cursor = now;
                    }
                }
                None => {
                    *slot = Some(TextMemo { world: world_key, cursor: now, entries: HashMap::new() })
                }
            }
            slot.as_ref()?
                .entries
                .get(id)?
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, value)| *value)
        });
        if let Some(value) = hit {
            return Ok(value);
        }
    }
    let value = text_measure_uncached(ctx, id, width, size, max_height, whole_words, run_bounds)?;
    if memo_ok {
        TEXT_MEMO.with(|cell| {
            if let Some(memo) = cell.borrow_mut().as_mut().filter(|memo| memo.world == world_key) {
                if memo.entries.len() >= 16_384 {
                    memo.entries.clear();
                }
                let shared = shared_id_for(ctx, id);
                let list = memo.entries.entry(shared).or_default();
                if list.len() >= 8 {
                    list.remove(0);
                }
                list.push((key, value));
            }
        });
    }
    Ok(value)
}

/// The text a text object lays out: its Text up to the first NUL ("a\0b"
/// reads 6, 14, as "a" does), and for a TextBox with no text its
/// PlaceholderText (an empty 200x50 TextBox with the placeholder "Type
/// something here" reads TextBounds 104, 14, and 195, 27 when TextScaled, and
/// AutomaticSize makes it 104x14; real 0.751 client, 24 Dec 2026, probe
/// gui13).
fn laid_out_text(ctx: &WorldRef, id: &str) -> Option<String> {
    let mut text = prop(ctx, id, "Text", Json::Null).as_str().map(ToOwned::to_owned)?;
    if text.is_empty() && ctx.borrow().nodes.class_name(id) == Some("TextBox") {
        if let Some(placeholder) = prop(ctx, id, "PlaceholderText", Json::Null).as_str() {
            text = placeholder.to_owned();
        }
    }
    if let Some(end) = text.find('\0') {
        text.truncate(end);
    }
    // No more than a text property holds on a real client.
    let most = crate::engine_services::MAX_MEASURED_TEXT_BYTES;
    if text.len() > most {
        let mut end = most;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    Some(text)
}

/// A RichText object's text and runs. Markup that does not parse is laid
/// out as the plain text it is: "<b>Hello" reads 45, 14 and ContentText
/// "<b>Hello" (real 0.751 client, 24 Dec 2026, probe gui13).
fn laid_out_runs(ctx: &WorldRef, id: &str) -> Option<(String, Option<Json>)> {
    let text = laid_out_text(ctx, id)?;
    if flag(&prop(ctx, id, "RichText", json!(false)), false) {
        if let Some((plain, runs)) = layout_runs(&text) {
            return Some((plain, Some(runs)));
        }
    }
    Some((text, None))
}

/// The smallest size among a RichText object's runs over its TextSize: 1
/// with no `<font size>` tag in it (see `text_in_room`).
fn smallest_run_ratio(ctx: &WorldRef, id: &str) -> f64 {
    let base = number(&prop(ctx, id, "TextSize", json!(14)), 14.);
    let Some((_, Some(Json::Array(runs)))) = laid_out_runs(ctx, id) else {
        return 1.;
    };
    let smallest = runs
        .iter()
        .filter(|run| run.get("text").and_then(Json::as_str).is_some_and(|text| !text.is_empty()))
        .map(|run| run.get("style").and_then(|style| style.get("size")).and_then(Json::as_f64).unwrap_or(base))
        .filter(|size| size.is_finite() && *size > 0.)
        .fold(f64::INFINITY, f64::min);
    if smallest.is_finite() && base > 0. {
        smallest / base
    } else {
        1.
    }
}

/// `run_bounds` keeps every run's size, scaled, between a UITextSizeConstraint's
/// bounds (see `text_in_room`).
fn text_measure_uncached(
    ctx: &WorldRef,
    id: &str,
    width: f64,
    size: Option<f64>,
    max_height: Option<f64>,
    whole_words: bool,
    run_bounds: Option<[f64; 2]>,
) -> Result<[f64; 2], String> {
    let (text, runs) = laid_out_runs(ctx, id).ok_or("text content unavailable")?;
    let rich = runs.is_some();
    let runs = runs.unwrap_or(Json::Null);
    let font = prop(ctx, id, "FontFace", Json::Null)
        .get("$font")
        .map(measure_font)
        .ok_or("text font unavailable")?;
    let base_size = number(&prop(ctx, id, "TextSize", json!(14)), 14.);
    let mut request = json!({"request_id":1,"kind":"bounds","text":text,"font":font,
        "size":base_size,"width":width,
        "layout_scale":(size.unwrap_or(base_size) / base_size).clamp(1e-6, 1e6),
        "line_height":number(&prop(ctx,id,"LineHeight",json!(1)),1.)});
    if rich {
        request["runs"] = runs;
    }
    if let Some([low, high]) = run_bounds {
        request["size_bounds"] = json!([low, high]);
    }
    if let Some(max_height) = max_height.filter(|h| h.is_finite()) {
        request["max_height"] = json!(max_height.max(0.));
    }
    if whole_words {
        request["break_words"] = json!(false);
    }
    let raw = serde_json::to_vec(&request).map_err(|_| "invalid text measure request")?;
    crate::engine_text_measure::measure(&raw)
}

/// The text engine takes exactly {family, weight, style}. Replicated fonts also
/// carry `cached_face_id`, and an unset family or weight comes through as ""
/// or 0, which Roblox draws with the default face.
pub(crate) fn measure_font(font: &Json) -> Json {
    let family = font
        .get("family")
        .and_then(Json::as_str)
        .filter(|f| f.starts_with("rbxasset://fonts/families/"))
        .unwrap_or("rbxasset://fonts/families/SourceSansPro.json");
    let weight = font
        .get("weight")
        .and_then(Json::as_u64)
        .filter(|w| (100..=900).contains(w))
        .map(|w| (w + 50) / 100 * 100)
        .unwrap_or(400)
        .clamp(100, 900);
    let style = u64::from(font.get("style").and_then(Json::as_u64) == Some(1));
    json!({"family": family, "weight": weight, "style": style})
}

fn is_text_object(ctx: &WorldRef, id: &str) -> bool {
    ctx.borrow()
        .nodes
        .class_name(id)
        .is_some_and(|cls| matches!(cls, "TextLabel" | "TextButton" | "TextBox"))
}

/// A text object's measured text, the room it has (both in screen pixels)
/// and the axes it sizes itself on. Text lays out in the rectangle the
/// object covers, so a negative Size measures like the positive one (a
/// -20x24 TextScaled label reads the same TextBounds as a 20x24 one on a real
/// 0.751 client, 23 Dec 2026). Along an axis the object sizes itself on
/// (AutomaticSize) the room is what its parent leaves it (see `text_room`).
/// `capped` keeps only the lines of wrapped text that fit that height (see
/// `text_in_room`); TextFits measures every line.
fn measured_text_box(
    ctx: &WorldRef,
    id: &str,
    capped: bool,
) -> Result<([f64; 2], [f64; 2], i64), String> {
    let disp = {
        let world = ctx.borrow();
        DisplayInfo::from_world(&world)
    };
    read_pass(ctx, id, |scratch| {
        let area = box_for_scratch(ctx, id, disp, scratch, None, 0)?;
        let shared = shared_id_for(ctx, id);
        let own = [area.w.abs(), area.h.abs()];
        let mut room = room_less_padding(ctx, id, &shared, own, area, scratch);
        // Sizing the object left its room here; in a grid, where
        // AutomaticSize does nothing, there is none.
        let mut automatic = 0;
        let offered = match scratch.offered.get(shared.as_ref()) {
            Some(offered) => Some((offered.axes, offered.extent)),
            None => (area.offer_axes != 0).then_some((i64::from(area.offer_axes), area.offer)),
        };
        if let Some((axes, extent)) = offered {
            automatic = axes;
            for axis in 0..2 {
                if automatic & (1 << axis) != 0 {
                    room[axis] = extent[axis];
                }
            }
        }
        let measured = text_in_room(ctx, id, room, text_scale(area.scale), capped)?;
        Ok((measured, room, automatic))
    })
}

/// What an object that sizes itself (AutomaticSize) may grow to along each
/// axis, in screen pixels; `own` (its box as it stands) along an axis it
/// does not size itself on. Read on a real 0.751 client, 24 Dec 2026
/// (probes gui6, gui9 and gui10), from text objects, which take all the room
/// they have when TextScaled:
///
/// - The room is what the parent's content area leaves from the object's
///   position: all of it at AnchorPoint 0, what lies before the position at
///   AnchorPoint 1, and in between `anchor * position + (1 - anchor) *
///   (extent - position)`. In a 120x90 frame a 0x0 TextScaled "Hello" label
///   reads 119, 67; at Position {0,40},{0,30} it reads 79, 44 (room 80x60);
///   at {0,-30},{0,-20} 149, 84; at {1,0},{1,0} with AnchorPoint 1, 1 it
///   reads 119, 67 again, and with AnchorPoint 0.5, 0.5 at 0, 0 or at
///   {0.5,0},{0.5,0} 60, 33.
/// - The object's own Size does not count: a 150x100 label there still fits
///   its text to 120x90 (TextBounds 116, 88 for the long line).
/// - The Position property counts in a list too, where it places nothing: a
///   second list item with Position {0,40},{0,30} reads 79, 44.
/// - A ScrollingFrame offers its canvas (a 200x100 frame with a 200x400
///   canvas: 199, 348) and a layer its screen area.
/// - A parent that sizes itself along the axis hands on what its own parent
///   leaves it, less its padding: in a 300x200 frame, a 0x0 automatic frame
///   at 100, 50 holding the label reads 192, 148 (room 200x150), and with
///   PaddingLeft 30 and PaddingBottom 15 and the label at 20, 10 the label
///   reads 147, 120 (room 150x125).
/// - The object's UISizeConstraint MaxSize caps the room (150x60: 107, 60).
#[allow(clippy::too_many_arguments)]
fn automatic_room(
    ctx: &WorldRef,
    id: &str,
    shared_id: &Arc<str>,
    display: DisplayInfo,
    scratch: &mut LayoutScratch,
    (container, container_box, content): (&str, Box2, Box2),
    position: ([f64; 2], [f64; 2]),
    anchor: [f64; 2],
    automatic: i64,
    own: Box2,
) -> Result<[f64; 2], String> {
    let mut room = [own.w.abs(), own.h.abs()];
    ensure_modifiers(ctx, id, shared_id, scratch);
    let bounds = scratch
        .modifiers
        .get(shared_id.as_ref())
        .and_then(|mods| mods.size_constraint)
        .map(|constraint| constraint.bounds_at_scale(own.scale));
    for axis in 0..2 {
        if automatic & (1 << axis) == 0 {
            continue;
        }
        let offered = offered_extent(ctx, container, container_box, content, axis, display, scratch, 0)?;
        let extent = if axis == 0 { content.w } else { content.h };
        let [scale, offset] = if axis == 0 { position.0 } else { position.1 };
        let at = scale * extent + offset * content.scale;
        room[axis] = room_from(offered, at, anchor[axis]);
        if let Some((_, max)) = bounds {
            room[axis] = room[axis].min(max[axis]);
        }
        room[axis] = finite_room(room[axis]);
    }
    Ok(room)
}

/// What an extent `offered` leaves an object whose anchor point sits at
/// `position` in it (see `automatic_room`).
fn room_from(offered: f64, position: f64, anchor: f64) -> f64 {
    let anchor = if anchor.is_finite() { anchor.clamp(0., 1.) } else { 0. };
    anchor * position + (1. - anchor) * (offered - position)
}

fn finite_room(room: f64) -> f64 {
    if room.is_nan() {
        0.
    } else {
        room.clamp(0., 1e9)
    }
}

/// What `container` offers what it holds along `axis` (0 across, 1 down):
/// its content extent, or, when it sizes itself along that axis, what its
/// own parent leaves it, less its padding (see `automatic_room`).
#[allow(clippy::too_many_arguments)]
fn offered_extent(
    ctx: &WorldRef,
    container: &str,
    container_box: Box2,
    content: Box2,
    axis: usize,
    display: DisplayInfo,
    scratch: &mut LayoutScratch,
    depth: usize,
) -> Result<f64, String> {
    let own = if axis == 0 { content.w } else { content.h };
    if depth > MAX_DEPTH || !fast_is_gui_object(ctx, container) {
        return Ok(own);
    }
    let shared = shared_id_for(ctx, container);
    let props = ensure_gui_props(ctx, container, &shared, scratch);
    let Some(position) = props.position else { return Ok(own) };
    if props.automatic_size & (1 << axis) == 0 {
        let handed = handed_on(ctx, container, &shared, container_box.scale, axis, display, scratch, depth)?;
        return Ok(handed.unwrap_or(own));
    }
    // Its own measurement, running or done, worked this out already.
    if let Some(offered) = scratch.offered.get(shared.as_ref()) {
        if offered.axes & (1 << axis) != 0 {
            return Ok(offered.extent[axis]);
        }
    }
    // So did the one an earlier pass ran, whose box this is.
    if container_box.offer_axes & (1 << axis) != 0 {
        return Ok(container_box.offer[axis]);
    }
    let Some(above) = parent(ctx, container) else { return Ok(own) };
    let above_shared = shared_id_for(ctx, &above);
    ensure_modifiers(ctx, &above, &above_shared, scratch);
    if scratch.modifiers.get(above_shared.as_ref()).unwrap().grid_layout.is_some() {
        return Ok(own);
    }
    let above_box = box_for_scratch(ctx, &above, display, scratch, None, depth + 1)?.normalized();
    if !above_box.attached && !scratch.measure_detached {
        return Ok(own);
    }
    let above_content = padded_container_area(ctx, &above, &above_shared, above_box, scratch);
    let offered =
        offered_extent(ctx, &above, above_box, above_content, axis, display, scratch, depth + 1)?;
    let extent = if axis == 0 { above_content.w } else { above_content.h };
    let [scale, offset] = if axis == 0 { position.0 } else { position.1 };
    let at = scale * extent + offset * above_content.scale;
    let mut room = room_from(offered, at, layout_anchor(props.anchor)[axis]);
    ensure_modifiers(ctx, container, &shared, scratch);
    let (constraint, padding) = {
        let mods = scratch.modifiers.get(shared.as_ref()).unwrap();
        (mods.size_constraint, mods.padding.clone())
    };
    if let Some(constraint) = constraint {
        room = room.min(constraint.bounds_at_scale(container_box.scale).1[axis]);
    }
    if let Some(padding) = padding {
        let sides = padding_sides(ctx, &padding, container_box.w, container_box.h, container_box.scale);
        room -= if axis == 0 { sides[0] + sides[1] } else { sides[2] + sides[3] };
    }
    Ok(finite_room(room))
}

/// What `id`, a container that does not size itself along `axis`, offers
/// what it holds there when a container above it does size itself; `None`
/// when none does (it then offers its content extent, see `offered_extent`).
/// `scale` is its box's.
///
/// Such a container offers its Size taken of the room it is itself offered,
/// not of the size its parent came to. In a 200x100 AutomaticSize Y frame
/// with 500 pixels of room, a {1,0},{1.5,0} frame holding a {1,0},{0.5,0}
/// AutomaticSize Y frame that holds a {1,0},{2,0} one: the outer frame reads
/// 1125 tall and so does the middle one, but the inner frame has 750 of
/// room (1.5 x 500), measures its child against half of that and reads 1500,
/// as the child does (real 0.751 client, 24 Dec 2026, probe gui17).
#[allow(clippy::too_many_arguments)]
fn handed_on(
    ctx: &WorldRef,
    id: &str,
    shared: &Arc<str>,
    scale: f64,
    axis: usize,
    display: DisplayInfo,
    scratch: &mut LayoutScratch,
    depth: usize,
) -> Result<Option<f64>, String> {
    if depth > MAX_DEPTH || class_is(ctx, id, "ScrollingFrame") {
        return Ok(None);
    }
    let Some(above) = parent(ctx, id).filter(|above| fast_is_gui_object(ctx, above)) else { return Ok(None) };
    let above_shared = shared_id_for(ctx, &above);
    ensure_modifiers(ctx, &above, &above_shared, scratch);
    if scratch.modifiers.get(above_shared.as_ref()).unwrap().grid_layout.is_some() {
        return Ok(None);
    }
    ensure_modifiers(ctx, id, shared, scratch);
    let (own_scale, constraint, padding) = {
        let mods = scratch.modifiers.get(shared.as_ref()).unwrap();
        (
            if mods.ui_scale.is_finite() && mods.ui_scale > 0. { mods.ui_scale } else { 1. },
            mods.size_constraint,
            mods.padding.clone(),
        )
    };
    let above_scale = scale / own_scale;
    let above_props = ensure_gui_props(ctx, &above, &above_shared, scratch);
    let bit = 1 << axis;
    let offered = if above_props.automatic_size & bit == 0 {
        handed_on(ctx, &above, &above_shared, above_scale, axis, display, scratch, depth + 1)?
    } else if let Some(offered) = scratch.offered.get(above_shared.as_ref()).filter(|offered| offered.axes & bit != 0) {
        Some(offered.extent[axis])
    } else {
        // Laid out in an earlier pass: worked out again from its own box.
        let above_box = box_for_scratch(ctx, &above, display, scratch, None, depth + 1)?.normalized();
        if !above_box.attached && !scratch.measure_detached {
            return Ok(None);
        }
        let above_content = padded_container_area(ctx, &above, &above_shared, above_box, scratch);
        Some(offered_extent(ctx, &above, above_box, above_content, axis, display, scratch, depth + 1)?)
    };
    let Some(offered) = offered else { return Ok(None) };
    let props = ensure_gui_props(ctx, id, shared, scratch);
    let (Some(size), Some(position)) = (props.size, props.position) else { return Ok(None) };
    let [at_scale, at_offset] = if axis == 0 { position.0 } else { position.1 };
    let at = at_scale * offered + at_offset * above_scale;
    let room = finite_room(room_from(offered, at, layout_anchor(props.anchor)[axis]));
    let [size_scale, size_offset] = if axis == 0 { size.0 } else { size.1 };
    let mut extent = ((size_scale * room + size_offset * above_scale) * own_scale).abs();
    if let Some(constraint) = constraint {
        let (min, max) = constraint.bounds_at_scale(scale);
        extent = extent.clamp(min[axis], max[axis]);
    }
    if let Some(padding) = padding {
        let whole = extent;
        for name in if axis == 0 { ["PaddingLeft", "PaddingRight"] } else { ["PaddingTop", "PaddingBottom"] } {
            extent -= read_udim(ctx, &padding, name, whole, scale.max(f64::MIN_POSITIVE)).unwrap_or(0.);
        }
    }
    Ok(Some(finite_room(extent)))
}

/// `room` less the object's own UIPadding.
fn room_less_padding(
    ctx: &WorldRef,
    id: &str,
    shared_id: &Arc<str>,
    mut room: [f64; 2],
    own: Box2,
    scratch: &mut LayoutScratch,
) -> [f64; 2] {
    ensure_modifiers(ctx, id, shared_id, scratch);
    let padding = scratch.modifiers.get(shared_id.as_ref()).and_then(|mods| mods.padding.clone());
    if let Some(padding) = padding {
        let scale = own.scale.max(f64::MIN_POSITIVE);
        for (axis, names) in [(0, ["PaddingLeft", "PaddingRight"]), (1, ["PaddingTop", "PaddingBottom"])] {
            let extent = if axis == 0 { own.w.abs() } else { own.h.abs() };
            for name in names {
                room[axis] -= read_udim(ctx, &padding, name, extent, scale).unwrap_or(0.0);
            }
            room[axis] = room[axis].max(0.0);
        }
    }
    room
}

/// A text object's text laid out in `room` (screen pixels), as TextBounds
/// reads it. `capped` keeps only the lines of wrapped text that fit the
/// room's height, at least one ("Welcome to my house!" at 14 wrapped in
/// 20x24 reads 20, 14); an object that sizes itself takes that capped
/// height (a wrapped line that needs five lines in a 60x45 room reads 55,
/// 42, real 0.751, 24 Dec 2026, probe gui10). Text that does not wrap, and
/// RichText wrapped or not, keeps all its lines: "Line one\nLine two\nLine
/// three" at 14 reads 50, 42 in a 200x20 label, a 200x0 one, a TextBox or a
/// TextButton alike (real 0.751, 23 Dec 2026).
///
/// TextScaled (which always comes with TextWrapped, see `world::
/// text_wrap_twin`) takes the biggest whole size at which every word fits
/// the width and the lines fit the height ("Welcome to my house!" in 25x24
/// reads 24, 18: size 6, three lines, as "Welcome" at 7 is wider than 25).
/// When no size fits, it lays out at the smallest size, breaking words. The
/// size is in screen pixels whatever UIScale is above: under a Scale of 2,
/// "Hello" in a 600x400 room reads 177, 100, as it does without one. It runs
/// from 1 to 100, or between a UITextSizeConstraint's bounds; RichText
/// without such a constraint has no upper bound: "<b>Hello</b>" reads 299,
/// 161 in 300x200 and 1000, 541 in 1000x600, 186, 100 once a
/// UITextSizeConstraint is there and 76, 40 with MaxTextSize 40. An empty
/// text is as tall as the size it would get (0, 50 in 200x50, 0, 100 in
/// 300x200), 0, TextSize when RichText (real 0.751, 24 Dec 2026, probes
/// gui9 and gui10).
fn text_in_room(
    ctx: &WorldRef,
    id: &str,
    available: [f64; 2],
    zoom: f64,
    capped: bool,
) -> Result<[f64; 2], String> {
    let wrapped = read_bool(ctx, id, "TextWrapped", false);
    let scaled = wrapped && read_bool(ctx, id, "TextScaled", false);
    let width = if wrapped {
        available[0].clamp(1.0, 32768.0)
    } else {
        0.0
    };
    let rich = read_bool(ctx, id, "RichText", false);
    let max_height = (capped && wrapped && !rich).then(|| available[1]);
    let text = laid_out_text(ctx, id);
    let empty = text.as_deref() == Some("");
    let spacing = || number(&prop(ctx, id, "LineHeight", json!(1)), 1.);
    let constrained = component(ctx, id, "UITextSizeConstraint").is_some();
    // Runs under a `<font size>` tag keep their proportion to the others
    // and a UITextSizeConstraint bounds each on its own (see below).
    let run_bounds = |minimum: f64, maximum: f64| (rich && constrained).then_some([minimum, maximum.max(minimum)]);
    if scaled && !(rich && empty) {
        let (minimum, mut maximum) = text_size_constraint_bounds(ctx, id, true);
        if rich && !constrained {
            maximum = available[1].ceil().clamp(minimum, 32768.0);
        }
        // The sizes tried are those of the smallest run; the others follow
        // in proportion: "A<font size=\"40\">B</font>C" at TextSize 20 in
        // 300x80 reads 74, 80 (B at 80, A and C at 40), and "<font size=
        // \"7\">Hi</font>" reads 58, 80 there, as "Hi" does. With a
        // UITextSizeConstraint of 10 to 25 all three read as their text at
        // 25 does (35, 25 and 19, 25): each run is kept in the bounds
        // (real 0.751 client, 24 Dec 2026, probe gui13).
        let ratio = if rich { smallest_run_ratio(ctx, id) } else { 1. };
        let bounds = run_bounds(minimum, maximum);
        let smallest = minimum.ceil() as u32;
        let mut low = smallest;
        let mut high = maximum.floor().max(f64::from(low)) as u32;
        if empty {
            let spacing = spacing();
            let fits = if spacing > 0. { (available[1] / spacing).floor() } else { f64::from(high) };
            let size = fits.clamp(f64::from(low), f64::from(high));
            return Ok([0., (size * spacing).ceil()]);
        }
        // The size one over the smallest is never taken: "W" reads 2, 2 at
        // TextSize 2 and 3, 3 at 3, yet TextScaled in a 200x2 or a 2x50 label
        // reads 1, 1, and 3, 3 in 200x3 (real 0.751 client, 24 Dec 2026,
        // probe gui12).
        let run_bounds = bounds;
        // RichText with no UITextSizeConstraint grows past where a word
        // still fits its line: six lines of "- New world! Canyons, Crown
        // City, Volcano Base!" in a 359x16217 label read 355, 16195, 79
        // lines of three or four letters each, where plain text stops at 100
        // (309, 4300) (real 0.751 client, 24 Dec 2026, probe gui15).
        let whole_words = !(rich && !constrained);
        let fits = |size: u32| -> Result<Option<[f64; 2]>, String> {
            let bounds =
                text_measure_at_size(ctx, id, width, Some(f64::from(size) / ratio), None, whole_words, run_bounds)?;
            Ok((bounds[0] <= available[0] && bounds[1] <= available[1]).then_some(bounds))
        };
        let mut best = None;
        low = smallest.saturating_add(2);
        while low <= high {
            let middle = low + (high - low) / 2;
            if let Some(bounds) = fits(middle)? {
                best = Some(bounds);
                low = middle + 1;
            } else {
                high = middle - 1;
            }
        }
        if best.is_none() {
            best = fits(smallest.max(1))?;
        }
        return match best {
            Some(bounds) => Ok(bounds),
            None => {
                text_measure_at_size(ctx, id, width, Some(minimum.ceil().max(1.0) / ratio), max_height, false, run_bounds)
            }
        };
    }
    // A UITextSizeConstraint bounds the size in screen pixels, after any
    // UIScale: under a Scale of 2, TextSize 14 with MaxTextSize 10 reads 19,
    // 10 (as with no UIScale at all), and TextSize 5 with MinTextSize 20
    // reads 37, 20; under 0.5, TextSize 14 with MaxTextSize 10 is 7 pixels
    // (14, 7) (real 0.751 client, 24 Dec 2026, probe gui11).
    //
    // In RichText each run is bounded on its own: "<font size=\"40\">Hi
    // </font>" at TextSize 20 reads 29, 40, 8, 10 with MaxTextSize 10, 22, 30
    // with 30, 29, 40 with MinTextSize 30 and 36, 50 with 50; "A<font size=
    // \"40\">B</font>C" reads 38, 40, 15, 10 with MaxTextSize 10 and 47, 40
    // with MinTextSize 30 (probe gui13).
    let (minimum, maximum) = text_size_constraint_bounds(ctx, id, false);
    let size = read_f64(ctx, id, "TextSize", 14.);
    let plain = if constrained {
        (size * zoom).clamp(minimum, maximum)
    } else {
        size.clamp(minimum, maximum) * zoom
    };
    // Text of spaces and tabs alone takes no room at all: "   " and "\t" read
    // 0, 0, where "" reads 0, 14 and "\n" 0, 28 (probe gui13).
    if text.as_deref().is_some_and(|text| !text.is_empty() && text.chars().all(|c| c == ' ' || c == '\t')) {
        return Ok([0., 0.]);
    }
    let bounds = run_bounds(minimum, maximum);
    let laid_out = if bounds.is_some() { size * zoom } else { plain };
    let mut bounds = text_measure_at_size(ctx, id, width, Some(laid_out), max_height, false, bounds)?;
    // An empty label or button still holds one line of its font, whatever
    // its LineHeight: TextBounds 0, 14 at TextSize 14 in SourceSans, and in
    // Legacy (the default face, whose lines are half as tall again) 0, 12 at
    // 8 and 0, 21 at 14, with LineHeight 1 or 2 (real 0.751 client, 23 and 26
    // Dec 2026, probe abs4 Q01).
    if empty {
        bounds[1] = font_line_height(ctx, id, plain).unwrap_or(plain).ceil();
    }
    Ok(bounds)
}

/// How tall one line of `id`'s font is at `size` screen pixels.
fn font_line_height(ctx: &WorldRef, id: &str, size: f64) -> Option<f64> {
    let font = prop(ctx, id, "FontFace", Json::Null).get("$font").map(measure_font)?;
    if !(size.is_finite() && size > 0.) {
        return None;
    }
    let request = json!({"request_id":1,"kind":"bounds","text":"x","font":font,"size":size,"width":0.,
        "layout_scale":1.,"line_height":1.});
    let raw = serde_json::to_vec(&request).ok()?;
    crate::engine_text_measure::measure(&raw).ok().map(|bounds| bounds[1]).filter(|h| h.is_finite() && *h > 0.)
}

fn text_bounds(lua: &mlua::Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<mlua::Value>> {
    if !is_text_object(ctx, id) {
        return Ok(None);
    }
    let bounds = layout_events::read(lua, ctx, id, || text_bounds_value(ctx, id)).map_err(err)?;
    display_vector(lua, bounds[0], bounds[1]).map(Some)
}

/// TextBounds of the text object `id`, as a script reads it.
fn text_bounds_value(ctx: &WorldRef, id: &str) -> Result<[f64; 2], String> {
    // Roblox (checked): text outside the DataModel is laid out nowhere
    // (TextBounds 0, 0, TextFits false), with a parent or without: a label in
    // a ScreenGui that was never parented, or in another label (real 0.751
    // client, 24 Dec 2026, probe gui2).
    if !gui_tree_is_rooted(ctx, id) {
        return Ok([0., 0.]);
    }
    let (bounds, _, _) = measured_text_box(ctx, id, true)?;
    Ok(bounds)
}

fn text_fits(lua: &mlua::Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<mlua::Value>> {
    if !is_text_object(ctx, id) {
        return Ok(None);
    }
    let fits = layout_events::read(lua, ctx, id, || text_fits_value(ctx, id)).map_err(err)?;
    Ok(Some(mlua::Value::Boolean(fits)))
}

/// TextFits of the text object `id`, as a script reads it (and as the
/// engine keeps it).
fn text_fits_value(ctx: &WorldRef, id: &str) -> Result<bool, String> {
    // Outside the DataModel text is not measured and TextFits stays what it
    // last was: true for a label that fitted, after its ScreenGui or the
    // label itself is unparented and after a Size of 5x5 out there; false for
    // one never laid out in the DataModel (real 0.751 client, 24 Dec 2026,
    // probes gui3 and gui4).
    if !gui_tree_is_rooted(ctx, id) {
        return Ok(last_text_fits(ctx, id));
    }
    let fits = text_fits_now(ctx, id)?;
    let world = ctx.borrow();
    let shared = world.nodes.shared_id(id).unwrap_or_else(|| Arc::from(id));
    world.gui_memory.note_text_fits(shared, fits);
    Ok(fits)
}

/// TextFits of a text object outside the DataModel: what it last read
/// inside. One that was laid out there and never read is measured once as it
/// stands (the engine measured it every frame), and that answer stays.
fn last_text_fits(ctx: &WorldRef, id: &str) -> bool {
    let (seen, laid_out) = {
        let world = ctx.borrow();
        let memory = &world.gui_memory;
        let laid_out = || {
            if let Some(placed) = memory.placed(id) {
                return placed.laid_out;
            }
            if !world.nodes.is_live(id) {
                return true;
            }
            // In a ScreenGui that left the DataModel: laid out there if it
            // was made before the engine's last layout then.
            let mut root = id.to_owned();
            for _ in 0..=MAX_DEPTH * 8 {
                match world.nodes.parent(&root).flatten() {
                    Some(above) => root = above,
                    None => break,
                }
            }
            memory.shown_with(&world, &root, id)
        };
        let seen = memory.text_fits(id);
        (seen, seen.is_none() && laid_out())
    };
    if let Some(fits) = seen {
        return fits;
    }
    if !laid_out {
        return false;
    }
    let fits = text_fits_now(ctx, id).unwrap_or(false);
    let world = ctx.borrow();
    let shared = world.nodes.shared_id(id).unwrap_or_else(|| Arc::from(id));
    world.gui_memory.note_text_fits(shared, fits);
    fits
}

fn text_fits_now(ctx: &WorldRef, id: &str) -> Result<bool, String> {
    let (bounds, available, automatic) = measured_text_box(ctx, id, false)?;
    // Text that does not wrap only has to fit across: a line measured 216, 24
    // fits a 300x10 label, and three 14 px lines (50, 42) fit a 200x20 or a
    // 200x0 one on a real 0.751 client (23 Dec 2026). RichText has to fit
    // both ways (those three lines in bold do not fit 200x20), and so does
    // the text of an object that sizes itself, against the room it has (see
    // `automatic_room`): "Hello world" (57, 14) in a label 5 high with
    // AutomaticSize X does not fit, nor does a 245 wide line in a label that
    // grew to 245 in a 120 wide frame (24 Dec 2026, probes gui7 and gui9).
    let across_only = automatic == 0
        && !read_bool(ctx, id, "TextWrapped", false)
        && !read_bool(ctx, id, "RichText", false);
    Ok(bounds[0] <= available[0] && (across_only || bounds[1] <= available[1]))
}

fn readonly_text_metric(
    _: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    _: mlua::Value,
) -> mlua::Result<bool> {
    if is_text_object(ctx, id) {
        return Err(err("TextBounds and TextFits are read-only"));
    }
    Ok(false)
}

#[cfg(test)]
fn box_for(
    ctx: &WorldRef,
    id: &str,
    display: &Json,
    cache: &mut HashMap<String, Box2>,
    _visiting: &mut HashSet<String>,
    depth: usize,
) -> Result<Box2, String> {
    if let Some(b) = cache.get(id) {
        return Ok(*b);
    }
    let mut disp = DisplayInfo::from_json(display);
    disp.topbar_left = topbar_left(&ctx.borrow());
    let b = with_layout_scratch(|scratch| {
        for (k, v) in cache.iter() {
            scratch.boxes.insert(shared_id_for(ctx, k), *v);
        }
        box_for_scratch(ctx, id, disp, scratch, None, depth)
    })?;
    cache.insert(id.into(), b);
    Ok(b)
}

fn box_for_scratch(
    ctx: &WorldRef,
    id: &str,
    display: DisplayInfo,
    scratch: &mut LayoutScratch,
    override_boxes: Option<&mut HashMap<Arc<str>, Box2>>,
    depth: usize,
) -> Result<Box2, String> {
    if let Some(ref map) = override_boxes {
        if let Some(b) = map.get(id) {
            return Ok(*b);
        }
    } else if let Some(b) = scratch.boxes.get(id) {
        return Ok(*b);
    } else if depth > 0 {
        // A container an earlier pass laid out in this tree: the box it
        // found then (see `kept`). The object a pass is for (depth 0) is
        // laid out again, for what else that works out.
        if let Some((shared, b)) = scratch.kept_boxes.get_key_value(id) {
            let (shared, b) = (Arc::clone(shared), *b);
            scratch.boxes.insert(shared, b);
            return Ok(b);
        }
    }
    if depth <= MAX_DEPTH && scratch.visiting.iter().any(|v| v.as_ref() == id) {
        if let Some(b) = scratch.provisional.get(id) {
            scratch.used_provisional = true;
            scratch.provisional_reads += 1;
            return Ok(*b);
        }
    }
    // Inside an AutomaticSize measurement (an override map holds the measured
    // ancestor's guess) a node that started this measurement is measured again
    // against that guess: reading a child's size sizes its AutomaticSize
    // parent, which measures the child. Its parent resolves from the map, so
    // one re-entry can't recurse further.
    let visits = scratch.visiting.iter().filter(|v| v.as_ref() == id).count();
    let reentry_ok = override_boxes.is_some() && visits == 1;
    if depth > MAX_DEPTH || (visits > 0 && !reentry_ok) {
        return Err("GUI ancestry cycle or depth limit".into());
    }
    let shared_id = shared_id_for(ctx, id);
    scratch.visiting.push(Arc::clone(&shared_id));
    let mut override_boxes = override_boxes;
    let result = compute_box_uncached(
        ctx,
        id,
        &shared_id,
        display,
        scratch,
        override_boxes.as_deref_mut(),
        depth,
    );
    scratch.visiting.pop();
    let b = result?;
    if let Some(map) = override_boxes {
        map.insert(shared_id, b);
    } else {
        if scratch.keeping {
            scratch.seen.push(Arc::clone(&shared_id));
        }
        scratch.boxes.insert(shared_id, b);
    }
    Ok(b)
}

// A folder organizes screens without adding a viewport, transform or inset.
fn screen_is_attached(world: &world::World, id: &str) -> bool {
    let mut next = world.nodes.parent(id).flatten();
    for _ in 1..MAX_DEPTH {
        let Some(parent) = next else { break };
        match world.nodes.class_name(&parent) {
            Some("Folder") => next = world.nodes.parent(&parent).flatten(),
            Some("CoreGui") => return true,
            Some("PlayerGui") => {
                let player = world.snapshot.get("local_player").and_then(Json::as_str);
                return player.is_some() && world.nodes.parent(&parent).flatten().as_deref() == player;
            }
            _ => break,
        }
    }
    false
}

fn compute_box_uncached(
    ctx: &WorldRef,
    id: &str,
    shared_id: &Arc<str>,
    display: DisplayInfo,
    scratch: &mut LayoutScratch,
    mut override_boxes: Option<&mut HashMap<Arc<str>, Box2>>,
    depth: usize,
) -> Result<Box2, String> {
    let is_screen_gui = class_is(ctx, id, "ScreenGui");
    let mut b = Box2::default();
    if is_screen_gui {
        let attached = screen_is_attached(&ctx.borrow(), id);
        if attached || scratch.measure_detached {
            ensure_modifiers(ctx, id, shared_id, scratch);
            let screen_scale = scratch
                .modifiers
                .get(shared_id.as_ref())
                .map_or(1.0, |m| m.ui_scale);
            // A NaN Scale leaves the layer its box; what it holds then has
            // no size (see `settle_bad_numbers`).
            if screen_scale < 0. {
                return Err("invalid UIScale".into());
            }
            if scratch.unrooted {
                let [x, y, w, h] = unrooted_layer_box(ctx, id, display);
                b = Box2 { x, y, w, h, scale: screen_scale, ..Box2::default() };
            } else if let Some([w, h]) = display.size {
                let mode = {
                    let world = ctx.borrow();
                    read_prop_parsed(&world, id, "ScreenInsets", enum_value).unwrap_or_else(|| {
                        if read_prop_parsed(&world, id, "IgnoreGuiInset", Json::as_bool)
                            .unwrap_or(false)
                        {
                            1
                        } else {
                            2
                        }
                    })
                };
                let [x, y, width, height] = display.inset_area(mode)?;
                b = Box2 {
                    x, y, w: width, h: height,
                    scale: screen_scale,
                    attached: attached && w > 0. && h > 0.,
                    ..Box2::default()
                };
            }
        }
    } else if scratch.measure_detached
        && class_is(ctx, id, "BillboardGui")
        && !billboard_is_placed(&ctx.borrow(), id)
    {
        b.scale = 1.;
    } else if matches!(ctx.borrow().nodes.class_name(id), Some("SurfaceGui" | "AdGui")) {
        // A point supplied directly to a non-screen layer is in its own
        // canvas, not in the screen-space stack used for player input.
        let [w, h] = surface_canvas_size(ctx, id);
        if scratch.keeping {
            if let Some(part) = surface_part(ctx, id) {
                scratch.outside.push(shared_id_for(ctx, &part));
            }
        }
        b = Box2 { w, h, scale: 1., attached: w > 0. && h > 0., ..Box2::default() };
    } else if class_is(ctx, id, "BillboardGui") {
        let [w,h] = udim2(&world::get_property(ctx, id, "Size").unwrap_or(Json::Null)).map(|(x, y)| {
            let [w,h] = display.size.unwrap_or_default();
            [x[0]*w+x[1], y[0]*h+y[1]]
        }).unwrap_or_else(|| display.size.unwrap_or_default());
        b = Box2 { w, h, scale: 1., attached: w > 0. && h > 0., ..Box2::default() };
    } else if fast_is_gui_object(ctx, id) {
        // Roblox (checked): an unparented GUI object measures no text
        // (TextBounds 0, 0); its box is laid out all the same.
        let Some(p) = parent(ctx, id) else {
            if !scratch.measure_detached {
                return Ok(b);
            }
            return root_object_box(ctx, id, shared_id, display, scratch);
        };
        let mut pb = box_for_scratch(
            ctx,
            &p,
            display,
            scratch,
            override_boxes.as_deref_mut(),
            depth + 1,
        )?;
        if !pb.attached && !scratch.measure_detached {
            return Ok(b);
        }
        // A parent with a negative size lays its children out in the
        // rectangle it covers (the center, which rotation uses, is the same).
        pb = pb.normalized();
        // A GuiObject whose parent is no GUI (a ModuleScript, a Model, a
        // Configuration; a Folder hands on its own parent) is not laid out:
        // real 0.751 reads its AbsolutePosition 0, 0 whatever its Position
        // and AnchorPoint, or the screen's corner (0, -58) when a ScreenGui
        // holds that parent, and sizes it against nothing (Size {0.5,100},
        // {0.5,40} reads 100, 40). Its children lay out in it as usual.
        let unplaced = scratch.measure_detached && !lays_out_in_gui(ctx, &p);
        if unplaced {
            let [x, y] = unplaced_origin(ctx, &p, display);
            pb = Box2 { x, y, scale: 1., ..Box2::default() };
        }
        // Rotate about the actual parent, not its padded or scrolled content.
        let parent_box = pb;
        let parent_is_gui = fast_is_gui_object(ctx, &p);
        let p_shared = shared_id_for(ctx, &p);
        ensure_modifiers(ctx, &p, &p_shared, scratch);
        ensure_modifiers(ctx, id, shared_id, scratch);
        let (p_has_grid, p_has_list, p_has_page, p_has_table, p_padding) = {
            let p_mods = scratch.modifiers.get(p_shared.as_ref()).unwrap();
            (
                p_mods.grid_layout.clone(),
                p_mods.list_layout.clone(),
                p_mods.page_layout.clone(),
                p_mods.table_layout.clone(),
                p_mods.padding.clone(),
            )
        };
        if parent_is_gui {
            if let Some(ref unsupported) = scratch
                .modifiers
                .get(shared_id.as_ref())
                .unwrap()
                .unsupported_constraint
            {
                return Err(format!("unsupported GUI size constraint {unsupported}"));
            }
        }
        // A layer's UIPadding insets what it holds like a GuiObject's: in an
        // IgnoreGuiInset ScreenGui with PaddingLeft 10 and PaddingTop 7 on a
        // 1000x600 screen, a {1,0},{1,0} frame reads 990, 593, and a list's
        // first item sits at 10, -51 (real 0.751 client, 24 Dec 2026, probe
        // gui9).
        if parent_is_gui || world::is_a(ctx, &p, "LayerCollector") {
            held_area(ctx, &p, &p_shared, &mut pb, p_padding.as_ref(), scratch);
        }
        let own_props = ensure_gui_props(ctx, id, shared_id, scratch);
        let (sx, sy) = own_props
            .size
            .ok_or_else(|| format!("GUI Size unavailable for {}", class(ctx, id)))?;
        let (px, py) = own_props
            .position
            .ok_or_else(|| format!("GUI Position unavailable for {}", class(ctx, id)))?;
        let anchor = layout_anchor(own_props.anchor);
        let (own_scale, own_size_constraint, own_aspect) = {
            let mods = scratch.modifiers.get(shared_id.as_ref()).unwrap();
            (mods.ui_scale, mods.size_constraint, mods.aspect_constraint)
        };
        if own_scale < 0. {
            return Err("invalid UIScale".into());
        }
        let constraint = own_props.size_constraint;
        // Not clamped at 0: Size {0,-20},{0,24} reads AbsoluteSize -20, 24,
        // and AnchorPoint offsets by that signed size (x 100, anchor 0.5
        // reads 110) on a real 0.751 client (23 Dec 2026).
        b.w = (sx[0] * (if constraint == 2 { pb.h } else { pb.w }) + sx[1] * pb.scale) * own_scale;
        b.h = (sy[0] * (if constraint == 1 { pb.w } else { pb.h }) + sy[1] * pb.scale) * own_scale;
        b.scale = pb.scale * own_scale;
        b.attached = pb.attached;
        b.basis = [pb.w, pb.h];
        if let Some(sc) = own_size_constraint {
            let (min, max) = sc.bounds_at_scale(b.scale);
            b.w = b.w.clamp(min[0], max[0]);
            b.h = b.h.clamp(min[1], max[1]);
        }
        let automatic = own_props.automatic_size;
        let in_grid = p_has_grid.is_some();
        // A ScrollingFrame's AutomaticSize sizes the frame itself, as for any
        // GuiObject (AutomaticCanvasSize is the separate canvas setting).
        if automatic != 0 && !in_grid {
            b = automatic_size(
                ctx,
                id,
                shared_id,
                display,
                (&p, parent_box, pb),
                (px, py),
                anchor,
                own_scale,
                automatic,
                b,
                scratch,
            )?;
        }
        if let Some(aspect) = own_aspect {
            apply_aspect_ratio_mod(aspect, &mut b.w, &mut b.h, true)?;
        }
        b.x = pb.x + px[0] * pb.w + px[1] * pb.scale - anchor[0] * b.w;
        b.y = pb.y + py[0] * pb.h + py[1] * pb.scale - anchor[1] * b.h;
        b.rotation = own_props.rotation;
        if let Some(ref grid_id) = p_has_grid {
            let unrooted = scratch.unrooted;
            apply_grid_layout(
                ctx,
                &p_shared,
                grid_id,
                id,
                own_size_constraint,
                own_aspect,
                pb,
                || if unrooted { [0., 0.] } else { unplaced_origin(ctx, &p, display) },
                &mut b,
                scratch,
            )?;
            // A way the grid could not place the cell reads the screen's
            // corner (a NaN CellPadding, see `apply_grid_layout`).
            if (b.x.is_nan() || b.y.is_nan()) && !parent_box.no_place {
                let origin = if scratch.unrooted {
                    [0., 0.]
                } else {
                    unplaced_origin(ctx, &p, display)
                };
                if b.x.is_nan() {
                    b.x = origin[0];
                }
                if b.y.is_nan() {
                    b.y = origin[1];
                }
            }
        } else if let Some(ref list_id) = p_has_list {
            apply_list_layout(ctx, &p_shared, list_id, id, pb, &mut b, scratch)?
        } else if let Some(ref page_id) = p_has_page {
            apply_page_layout(ctx, &p_shared, page_id, id, display, pb, &mut b, scratch)?
        } else if let Some(ref table_id) = p_has_table {
            apply_table_layout(ctx, &p_shared, table_id, id, pb, &mut b, scratch)?
        } else if parent_is_gui {
            if let Some(gp) = parent(ctx, &p) {
                let gp_shared = shared_id_for(ctx, &gp);
                ensure_modifiers(ctx, &gp, &gp_shared, scratch);
                let gp_table = scratch
                    .modifiers
                    .get(gp_shared.as_ref())
                    .and_then(|m| m.table_layout.clone());
                if let Some(table_id) = gp_table {
                    let gp_box = box_for_scratch(
                        ctx,
                        &gp,
                        display,
                        scratch,
                        override_boxes.as_deref_mut(),
                        depth + 2,
                    )?;
                    if gp_box.attached || scratch.measure_detached {
                        let gp_area = padded_container_area(ctx, &gp, &gp_shared, gp_box, scratch);
                        apply_table_cell_layout(
                            ctx, &gp_shared, &table_id, id, gp_area, &mut b, scratch,
                        )?;
                    }
                }
            }
        }
        if unplaced {
            let [x, y] = unparented_position(ctx, id, (px, py), anchor, b.w, b.h);
            b.x = pb.x + x;
            b.y = pb.y + y;
        }
        b.basis = [pb.w, pb.h];
        if parent_box.no_place
            || parent_box.no_measure
            || !(b.x.is_finite() && b.y.is_finite() && b.w.is_finite() && b.h.is_finite())
        {
            let origin = if scratch.unrooted {
                [0., 0.]
            } else {
                unplaced_origin(ctx, &p, display)
            };
            settle_bad_numbers(ctx, id, origin, parent_box, &mut b);
        } else {
            let unrooted = scratch.unrooted;
            round_huge_box(&mut b, || {
                if unrooted {
                    [0., 0.]
                } else {
                    unplaced_origin(ctx, &p, display)
                }
            });
        }
        // What draws and takes input works in numbers: an object with an
        // infinite side or place is left out there, as one with no Size was.
        if !scratch.measure_detached
            && !(b.x.is_finite() && b.y.is_finite() && b.w.is_finite() && b.h.is_finite())
        {
            return Err(format!("GUI layout of {} is not finite", class(ctx, id)));
        }
        b.inherit_rotation(parent_box);
    } else if scratch.measure_detached {
        // A Folder only organizes; anything else that is no layer measures
        // its GUI children against 0, 0 (offsets still count).
        if class_is(ctx, id, "Folder") {
            if let Some(p) = parent(ctx, id) {
                let mut pb =
                    box_for_scratch(ctx, &p, display, scratch, override_boxes, depth + 1)?;
                pb.attached = false;
                return Ok(pb);
            }
        }
        b.scale = 1.;
    }
    Ok(b)
}

/// What a GuiObject reads when its layout holds a number that is no number.
/// The engine writes an object's AbsoluteSize unless it came out NaN, and
/// its AbsolutePosition unless that did; what it does not write keeps its
/// last value, 0, 0 (the screen's corner) for an object never laid out.
/// Read on a real 0.751 client, 24 Dec 2026 (probes gui1 and gui2), for a
/// 100x50 frame at 10, 20 in an IgnoreGuiInset ScreenGui:
///
/// - Size {nan,0},{0,50}, Position {0,10},{nan,0} or AnchorPoint nan, 0 set
///   after a layout: the frame and a {0.5,0},{0.5,0} child keep 10, -38
///   100x50 and 15, -33 50x25; a finite write lays them out again. Set
///   before the first layout the frame reads 0, -58 0, 0 (the anchor case
///   0, -58 100, 50: only the position has the NaN).
/// - A NaN position leaves sizes alone: with Position {nan,0},{0,20}, Size
///   60x30 reads 60, 30 and the child 30, 15, both where they were, and a
///   frame added then reads 0, -58 8, 8.
/// - An infinite size is written and has no position (the middle of an
///   infinite box is nowhere): Size {inf,0},{0,50} reads 0, -58 INF, 50, and
///   its {0.5,0},{0,5} child is not laid out at all (0, -58 0, 0).
/// - An infinite position is a position: Position {0,0},{inf,0} reads 0, INF.
/// - A NaN UIScale on the frame is the same as a NaN size, for it and for
///   what it holds (a child's new Size changes nothing while it lasts).
///
/// So a NaN reaches down: under an object with no position nothing is
/// placed, and under one with no finite size nothing is measured either.
fn settle_bad_numbers(ctx: &WorldRef, id: &str, origin: [f64; 2], parent: Box2, b: &mut Box2) {
    let size_nan = parent.no_measure || b.w.is_nan() || b.h.is_nan();
    let size_infinite = !size_nan && (b.w.is_infinite() || b.h.is_infinite());
    let position_nan =
        parent.no_place || size_nan || size_infinite || b.x.is_nan() || b.y.is_nan();
    if !size_nan && !position_nan {
        return;
    }
    let [x, y, w, h] = ctx.borrow().gui_memory.kept(id).unwrap_or([0.; 4]);
    if size_nan {
        b.w = w;
        b.h = h;
    }
    if position_nan {
        b.x = x + origin[0];
        b.y = y + origin[1];
    }
    b.no_measure = size_nan || size_infinite;
    b.no_place = position_nan;
}

/// The engine holds a box as 32-bit floats about its middle, counted from
/// the screen's corner, which shows once a side is too long for them: a
/// frame {0,2147483647},{0,50} at 10, 20 reads AbsolutePosition 0, -38 and a
/// {0.5,0} wide child of it at {0.5,0} reads 1.07374182e+09 for both (real
/// 0.751 client, 24 Dec 2026, probe gui2). Boxes of ordinary size are left
/// as computed. `origin` is where the screen's corner is in layout space.
fn round_huge_box(b: &mut Box2, origin: impl FnOnce() -> [f64; 2]) {
    const HUGE: f64 = 16_777_216.;
    if b.x.abs() < HUGE && b.y.abs() < HUGE && b.w.abs() < HUGE && b.h.abs() < HUGE {
        return;
    }
    let origin = origin();
    let through_middle = |start: &mut f64, length: &mut f64, origin: f64| {
        if length.abs() < HUGE && start.abs() < HUGE {
            return;
        }
        let size = *length as f32;
        let half = size * 0.5;
        let middle = (*start - origin) as f32 + half;
        *length = f64::from(size);
        *start = f64::from(middle - half) + origin;
    };
    through_middle(&mut b.x, &mut b.w, origin[0]);
    through_middle(&mut b.y, &mut b.h, origin[1]);
}

/// AnchorPoint as layout takes it: an infinite one acts as 1 (a 100 wide
/// frame at x 10 with AnchorPoint inf, 0 reads x -90 on a real 0.751 client,
/// 24 Dec 2026, probe gui2); NaN stays and leaves the object no position.
fn layout_anchor(anchor: [f64; 2]) -> [f64; 2] {
    anchor.map(|a| if a == f64::INFINITY { 1. } else { a })
}

/// The box of a ScreenGui outside the DataModel, as its contents lay out in
/// it (see `with_unrooted_scratch`): the one it has on screen once it has
/// been in the DataModel, counted from the screen's corner, else 800x600 at
/// 0, 0.
fn unrooted_layer_box(ctx: &WorldRef, id: &str, display: DisplayInfo) -> [f64; 4] {
    match left_layer_box(ctx, id) {
        Some([x, y, w, h]) => [x + display.core_insets[0], y + display.core_insets[1], w, h],
        None => [0., 0., UNROOTED_LAYER_SIZE[0], UNROOTED_LAYER_SIZE[1]],
    }
}

/// What a ScreenGui that left the DataModel reads: the screen's box still,
/// by its insets as they are now. An IgnoreGuiInset layer reads 0, -58
/// 1000x600 after `Parent = nil`, and 0, 0 1000x542 once IgnoreGuiInset is
/// set false out there (real 0.751 client, 24 Dec 2026, probe gui4). `None`
/// for one that was never in the DataModel.
fn left_layer_box(ctx: &WorldRef, id: &str) -> Option<[f64; 4]> {
    let world = ctx.borrow();
    if !world.gui_memory.shown(id) {
        return None;
    }
    layout_memory::layer_box(&world, id)
}

/// Where a GuiObject with no layout parent sits, from the corner it counts
/// from: where its last layout under a parent left it (see
/// `layout_memory::Placement`), 0, 0 if it never had one. `position` and
/// `anchor` are its own, `w` and `h` its size now.
fn unparented_position(
    ctx: &WorldRef,
    id: &str,
    position: ([f64; 2], [f64; 2]),
    anchor: [f64; 2],
    w: f64,
    h: f64,
) -> [f64; 2] {
    let world = ctx.borrow();
    if let Some(placed) = world.gui_memory.placed(id) {
        return [placed.point[0] - placed.anchor[0] * w, placed.point[1] - placed.anchor[1] * h];
    }
    if world.nodes.is_live(id) {
        return [0., 0.];
    }
    // Destroyed with its tree, which had laid it out: a frame at {0,10},
    // {0,20} with AnchorPoint 0.5, 0.5 reads -40, -5 after its ScreenGui is
    // destroyed.
    let (x, y) = position;
    [x[1] - anchor[0] * w, y[1] - anchor[1] * h]
}

/// A GuiObject with no parent (see `with_unrooted_scratch`): sized from its
/// offsets and its own UIScale, constraints and AutomaticSize, against no
/// parent at all.
fn root_object_box(
    ctx: &WorldRef,
    id: &str,
    shared_id: &Arc<str>,
    display: DisplayInfo,
    scratch: &mut LayoutScratch,
) -> Result<Box2, String> {
    ensure_modifiers(ctx, id, shared_id, scratch);
    let props = ensure_gui_props(ctx, id, shared_id, scratch);
    let (sx, sy) = props
        .size
        .ok_or_else(|| format!("GUI Size unavailable for {}", class(ctx, id)))?;
    let (px, py) = props
        .position
        .ok_or_else(|| format!("GUI Position unavailable for {}", class(ctx, id)))?;
    let anchor = layout_anchor(props.anchor);
    let (own_scale, size_constraint, aspect) = {
        let mods = scratch.modifiers.get(shared_id.as_ref()).unwrap();
        if let Some(ref unsupported) = mods.unsupported_constraint {
            return Err(format!("unsupported GUI size constraint {unsupported}"));
        }
        (mods.ui_scale, mods.size_constraint, mods.aspect_constraint)
    };
    if own_scale < 0. {
        return Err("invalid UIScale".into());
    }
    let nowhere = Box2 { scale: 1., ..Box2::default() };
    let mut b = Box2 {
        w: (sx[0] * 0. + sx[1]) * own_scale,
        h: (sy[0] * 0. + sy[1]) * own_scale,
        scale: own_scale,
        ..Box2::default()
    };
    if let Some(sc) = size_constraint {
        let (min, max) = sc.bounds_at_scale(b.scale);
        b.w = b.w.clamp(min[0], max[0]);
        b.h = b.h.clamp(min[1], max[1]);
    }
    if props.automatic_size != 0 {
        b = automatic_size(
            ctx,
            id,
            shared_id,
            display,
            ("", nowhere, nowhere),
            (px, py),
            anchor,
            own_scale,
            props.automatic_size,
            b,
            scratch,
        )?;
    }
    if let Some(aspect) = aspect {
        apply_aspect_ratio_mod(aspect, &mut b.w, &mut b.h, true)?;
    }
    [b.x, b.y] = unparented_position(ctx, id, (px, py), anchor, b.w, b.h);
    b.rotation = props.rotation;
    if !(b.x.is_finite() && b.y.is_finite() && b.w.is_finite() && b.h.is_finite()) {
        settle_bad_numbers(ctx, id, [0., 0.], nowhere, &mut b);
    } else {
        round_huge_box(&mut b, || [0., 0.]);
    }
    Ok(b)
}

/// `parent`, or the first ancestor past the Folders it sits in, is a GUI
/// object or layer, so a GuiObject in it is laid out (see `unplaced`).
fn lays_out_in_gui(ctx: &WorldRef, parent: &str) -> bool {
    let mut current = parent.to_owned();
    for _ in 0..=MAX_DEPTH {
        if world::is_a(ctx, &current, "GuiBase2d") {
            return true;
        }
        if !class_is(ctx, &current, "Folder") {
            return false;
        }
        match self::parent(ctx, &current) {
            Some(next) => current = next,
            None => return false,
        }
    }
    false
}

/// Where a GuiObject that is not laid out sits: the screen's top-left
/// corner, in the inset space a ScreenGui's AbsolutePosition uses, when the
/// nearest layer above it is a ScreenGui, whatever its ScreenInsets and
/// wherever it is (a Configuration in a Frame in a ScreenGui, or in an
/// IgnoreGuiInset one, or in one in ReplicatedStorage, reads 0, -58 on a real
/// 0.751 client, 23 Dec 2026); else 0, 0 (in a SurfaceGui too).
fn unplaced_origin(ctx: &WorldRef, parent: &str, display: DisplayInfo) -> [f64; 2] {
    let mut next = Some(parent.to_owned());
    for _ in 0..=MAX_DEPTH {
        let Some(current) = next else { break };
        if world::is_a(ctx, &current, "LayerCollector") {
            if class_is(ctx, &current, "ScreenGui") {
                // 0 - inset, not -inset: no inset reads 0, never -0.
                return [0. - display.core_insets[0], 0. - display.core_insets[1]];
            }
            break;
        }
        next = self::parent(ctx, &current);
    }
    [0., 0.]
}

/// Turns `area`, the box of the container `id`, into the area its children
/// are laid out in: a ScrollingFrame's canvas, moved by CanvasPosition, and
/// what the container's UIPadding leaves of it.
///
/// A ScrollingFrame's children lay out on its canvas, AbsoluteCanvasSize: a
/// {1,0},{1,0} child of a 100x50 frame whose canvas is 100x1084 reads 100,
/// 1084 (real 0.751 client, 23 Dec 2026), and with VerticalScrollBarInset
/// Always in a 378x166 frame with CanvasSize {0,0},{3,0} a {1,0},{0.5,0}
/// child reads 367, 900, the canvas being 367 wide (24 Dec 2026, probe
/// gui15).
///
/// Not so while the canvas sizes itself (AutomaticCanvasSize, along either
/// axis): a child's Scale is then of the frame, on both axes. In a 378x166
/// frame with AutomaticCanvasSize Y, a list of {0.9,0},{0.21,0} and {0.95,0},
/// {0.68,0} labels reads them 34.86 and 112.88 tall however many there are
/// (canvas 256.04 with six), a {0.5,0},{2,0} child reads 189, 332 in a canvas
/// of 332, and with CanvasSize {2,0},{0,0} as well (a canvas 2000 wide) a
/// {1,0},{0.5,0} child reads 378, 83. The UIPadding still moves the children
/// (its Scale is of the canvas: PaddingTop {0.1,0} in a canvas of 498 puts a
/// child 49.8 down) but takes nothing off what their Scale is of: with
/// PaddingLeft 20, PaddingTop 30 and PaddingBottom 10 a {1,0},{1,0} child
/// reads 378, 166 at 20, 30. Under a list the padding does come off across
/// the axes the canvas does not size itself on: with PaddingLeft 5 a {1,0},
/// {0.5,0} item reads 373, 83 (probes gui14 and gui16).
fn held_area(
    ctx: &WorldRef,
    id: &str,
    shared_id: &Arc<str>,
    area: &mut Box2,
    padding: Option<&Arc<str>>,
    scratch: &mut LayoutScratch,
) {
    let whole = *area;
    area.w -= area.grown[0];
    area.h -= area.grown[1];
    area.grown = [0.; 2];
    if class_is(ctx, id, "ScrollingFrame") {
        let scale = area.scale;
        let canvas = scroll_canvas_scratch(ctx, id, shared_id, whole, scratch);
        // A frame that sizes itself too (AutomaticSize) lays out what it
        // holds on the canvas of the size it had before that grew it: with
        // {1,0},{0.5,0} and {1,0},{0.75,0} items in a list, the frame reads
        // 788 tall, as its canvas does, and the items 314 and 471, of 628
        // (real 0.751 client, 24 Dec 2026, probe gui15).
        let extent = if whole.grown == [0.; 2] {
            canvas
        } else {
            scroll_canvas_scratch(ctx, id, shared_id, *area, scratch)
        };
        // CanvasPosition moves the canvas whether or not the frame scrolls:
        // CanvasPosition 0, 100 puts a child at y 150 at y 60 in a frame at
        // y 10 with ScrollingEnabled false too (real 0.751, 23 Dec 2026).
        // What it holds moves by whole pixels: scrolled to CanvasPosition
        // 0, 90.04, an item at y 42 reads -48 and one at 297.04 reads 207.04
        // (24 Dec 2026, probe gui14).
        if let Some(offset) = read_vec2(ctx, id, "CanvasPosition") {
            area.x -= (offset[0] * scale).clamp(0., (canvas[0] - whole.w).max(0.)).round();
            area.y -= (offset[1] * scale).clamp(0., (canvas[1] - whole.h).max(0.)).round();
        }
        if read_enum(ctx, id, "AutomaticCanvasSize", 0) != 0 {
            held_on_canvas(ctx, id, shared_id, area, extent, scratch);
            return;
        }
        area.w = extent[0];
        area.h = extent[1];
    }
    if let Some(layout) = padding {
        let sides = padding_sides(ctx, layout, area.w, area.h, area.scale);
        pad_area(area, sides);
    }
}

/// `held_area` for a ScrollingFrame whose canvas, `extent`, sizes itself.
fn held_on_canvas(
    ctx: &WorldRef,
    id: &str,
    shared_id: &Arc<str>,
    area: &mut Box2,
    extent: [f64; 2],
    scratch: &mut LayoutScratch,
) {
    ensure_modifiers(ctx, id, shared_id, scratch);
    let (padding, arranged) = {
        let mods = scratch.modifiers.get(shared_id.as_ref()).unwrap();
        (mods.padding.clone(), mods.list_layout.is_some() || mods.grid_layout.is_some())
    };
    let Some(padding) = padding else { return };
    let automatic = read_enum(ctx, id, "AutomaticCanvasSize", 0);
    let sides = padding_sides(ctx, &padding, extent[0], extent[1], area.scale);
    let mut padded = *area;
    pad_area(&mut padded, sides);
    if arranged && automatic & 1 == 0 {
        area.x = padded.x;
        area.w = padded.w;
    } else {
        area.x += sides[0];
    }
    if arranged && automatic & 2 == 0 {
        area.y = padded.y;
        area.h = padded.h;
    } else {
        area.y += sides[2];
    }
}

fn padded_container_area(
    ctx: &WorldRef,
    container_id: &str,
    container_shared: &Arc<str>,
    mut area: Box2,
    scratch: &mut LayoutScratch,
) -> Box2 {
    if !fast_is_gui_object(ctx, container_id) && !world::is_a(ctx, container_id, "LayerCollector") {
        return area;
    }
    ensure_modifiers(ctx, container_id, container_shared, scratch);
    let pad_id = scratch
        .modifiers
        .get(container_shared.as_ref())
        .and_then(|m| m.padding.clone());
    held_area(ctx, container_id, container_shared, &mut area, pad_id.as_ref(), scratch);
    area
}

#[allow(clippy::too_many_arguments)]
fn automatic_size(
    ctx: &WorldRef,
    id: &str,
    shared_id: &Arc<str>,
    display: DisplayInfo,
    (parent_id, parent_box, parent): (&str, Box2, Box2),
    position: ([f64; 2], [f64; 2]),
    anchor: [f64; 2],
    own_scale: f64,
    automatic: i64,
    mut base: Box2,
    scratch: &mut LayoutScratch,
) -> Result<Box2, String> {
    // Text outside the DataModel is not measured (see `with_unrooted_scratch`).
    let text_node = is_text_object(ctx, id) && !scratch.unrooted;
    ensure_modifiers(ctx, id, shared_id, scratch);
    let (own_padding_id, own_size_constraint, children_range) = {
        let mods = scratch.modifiers.get(shared_id.as_ref()).unwrap();
        (mods.padding.clone(), mods.size_constraint, mods.gui_children_range)
    };
    let size_bounds = own_size_constraint.map(|sc| sc.bounds_at_scale(base.scale));
    // The room the object has, and with it what it leaves what it holds.
    // Children read that while this measurement runs and after it, so it is
    // noted before anything else (a remembered result returns early).
    let whole_room = automatic_room(
        ctx,
        id,
        shared_id,
        display,
        scratch,
        (parent_id, parent_box, parent),
        position,
        anchor,
        automatic,
        base,
    )?;
    let room = room_less_padding(ctx, id, shared_id, whole_room, base, scratch);
    // Its box says so too, for the passes that find the box already made.
    base.offer_axes = (automatic & 3) as u8;
    base.offer = room;
    let outer = scratch
        .offered
        .insert(Arc::clone(shared_id), Offered { extent: room, axes: automatic, measuring: true });
    let result = automatic_size_in_room(
        ctx, id, shared_id, display, parent, position, anchor, own_scale, automatic, base,
        (room, whole_room), text_node, own_padding_id, size_bounds, children_range, scratch,
    );
    // An outer measurement of this same object (see `box_for_scratch`) goes
    // on with what it had.
    match outer {
        Some(outer) if outer.measuring => {
            scratch.offered.insert(Arc::clone(shared_id), outer);
        }
        _ => {
            if let Some(offered) = scratch.offered.get_mut(shared_id.as_ref()) {
                offered.measuring = false;
            }
        }
    }
    result
}

/// `own`, a container's box, resized along `axes` (AutomaticSize's bits) so
/// that what its UIPadding leaves is `extent` there.
fn box_with_content(
    ctx: &WorldRef,
    padding: Option<&Arc<str>>,
    mut own: Box2,
    axes: i64,
    extent: [f64; 2],
) -> Box2 {
    for (axis, names) in [(0, ["PaddingLeft", "PaddingRight"]), (1, ["PaddingTop", "PaddingBottom"])] {
        if axes & (1 << axis) == 0 {
            continue;
        }
        let (mut offsets, mut scales) = (0., 0.);
        if let Some(padding) = padding {
            for name in names {
                offsets += read_udim(ctx, padding, name, 0., own.scale).unwrap_or(0.);
                scales += read_udim(ctx, padding, name, 1., 0.).unwrap_or(0.);
            }
        }
        let whole = if scales.is_finite() && scales < 1. {
            (extent[axis] + offsets) / (1. - scales)
        } else {
            extent[axis] + offsets
        };
        let whole = if whole.is_finite() { whole.max(0.) } else { extent[axis].max(0.) };
        if axis == 0 {
            own.w = whole
        } else {
            own.h = whole
        }
    }
    own
}

/// Whether `id` holds no GuiObject at all, shown or hidden.
fn holds_no_gui_object(ctx: &WorldRef, id: &Arc<str>, scratch: &mut LayoutScratch) -> bool {
    ensure_modifiers(ctx, id, id, scratch);
    let range = scratch.modifiers.get(id.as_ref()).unwrap().gui_children_range;
    range.0 == range.1
}

/// What `child`, a GuiObject that holds others and does not size itself,
/// asks of the first stage of a measurement above it (see
/// `automatic_size_in_room`), along `axes`; its own size along the others.
/// `holder` is its parent and `holder_box` that parent's box as the stage
/// has it. The child is as large as the room it is offered makes it, and
/// what it holds is measured in that: a child with nothing in it against the
/// holder's Size taken once more of that size, a holder of others the same
/// way, one that sizes itself by its own first stage.
#[allow(clippy::too_many_arguments)]
fn held_measure(
    ctx: &WorldRef,
    display: DisplayInfo,
    scratch: &mut LayoutScratch,
    holder: &Arc<str>,
    holder_box: Box2,
    child: &Arc<str>,
    axes: i64,
    depth: usize,
) -> Result<[f64; 2], String> {
    let holder_padding = {
        ensure_modifiers(ctx, holder, holder, scratch);
        scratch.modifiers.get(holder.as_ref()).unwrap().padding.clone()
    };
    let props = ensure_gui_props(ctx, child, child, scratch);
    let content = padded_container_area(ctx, holder, holder, holder_box, scratch);
    // The room the holder leaves the child, as for an object that sizes
    // itself (see `automatic_room`).
    let mut offered = [content.w, content.h];
    if let Some((px, py)) = props.position {
        let anchor = layout_anchor(props.anchor);
        for axis in 0..2 {
            if axes & (1 << axis) == 0 {
                continue;
            }
            let [scale, offset] = if axis == 0 { px } else { py };
            let at = scale * offered[axis] + offset * content.scale;
            offered[axis] = finite_room(room_from(offered[axis], at, anchor[axis]));
        }
    }
    let mut local = scratch.auto_boxes_pool.pop().unwrap_or_default();
    let result = (|| -> Result<[f64; 2], String> {
        local.clear();
        local.insert(
            Arc::clone(holder),
            box_with_content(ctx, holder_padding.as_ref(), holder_box, axes, offered),
        );
        let own = box_for_scratch(ctx, child, display, scratch, Some(&mut local), 0)?;
        let mut asked = [0.0f64; 2];
        ensure_modifiers(ctx, child, child, scratch);
        let range = scratch.modifiers.get(child.as_ref()).unwrap().gui_children_range;
        let mut again: Option<HashMap<Arc<str>, Box2>> = None;
        for idx in range.0..range.1 {
            let held = Arc::clone(&scratch.gui_children_arena[idx as usize]);
            let held_props = ensure_gui_props(ctx, &held, &held, scratch);
            if !held_props.visible {
                continue;
            }
            let size = if holds_no_gui_object(ctx, &held, scratch) {
                if again.is_none() {
                    let mut map = scratch.auto_boxes_pool.pop().unwrap_or_default();
                    map.clear();
                    map.insert(
                        Arc::clone(holder),
                        box_with_content(ctx, holder_padding.as_ref(), holder_box, axes, [own.w.abs(), own.h.abs()]),
                    );
                    again = Some(map);
                }
                let b = box_for_scratch(ctx, &held, display, scratch, again.as_mut(), 0)?;
                [b.w, b.h]
            } else if held_props.automatic_size != 0 || depth >= MAX_DEPTH {
                let b = box_for_scratch(ctx, &held, display, scratch, Some(&mut local), 0)?;
                [b.w, b.h]
            } else {
                held_measure(ctx, display, scratch, child, own, &held, axes, depth + 1)?
            };
            asked[0] = asked[0].max(size[0]);
            asked[1] = asked[1].max(size[1]);
        }
        if let Some(mut map) = again {
            map.clear();
            scratch.auto_boxes_pool.push(map);
        }
        Ok([
            if axes & 1 != 0 { asked[0] } else { own.w },
            if axes & 2 != 0 { asked[1] } else { own.h },
        ])
    })();
    local.clear();
    scratch.auto_boxes_pool.push(local);
    result
}

/// The size of an object that sizes itself (AutomaticSize), in two stages.
/// Read on a real 0.751 client, 24 Dec 2026 (probes gui14 to gui17), in a
/// 1000x600 IgnoreGuiInset ScreenGui, for a 200x100 frame at 100, 100 with
/// AutomaticSize Y (so 500 pixels of room below it):
///
/// 1. What it holds is measured, and the frame takes that or its own Size,
///    whichever is larger, within its UISizeConstraint.
/// 2. What it holds is laid out in that size, and the frame grows to what
///    that covers. It does not shrink back, and a UISizeConstraint no longer
///    counts: with MaxSize 180 a 300 tall child makes the frame 300 tall.
///
/// A child sized by Scale reads the two stages apart. With no layout object
/// the first stage measures each child against the frame's own Size: a
/// {1,0},{1.5,0} child is 150 there, so the frame takes 150, the child is
/// laid out as 225, and the frame reads 225 (a {1,0},{4,0} child: 1600; a
/// {1,0},{0.5,0} one: 50 in a frame of 100). Only sizes and Offset positions
/// count in the first stage: a {0.5,0},{0.5,0} child at {0.75,0},{0.75,0}
/// stays 100x50 at 150, 75 and the frame reads 250x125, and a 100 tall child
/// at {0,0},{0,50} under PaddingTop 10 and PaddingBottom 20 makes it 180.
/// The frame's Size is taken of its room there, not of its parent: with
/// Size {0,200},{0.5,0} (300 tall) the {1,0},{1.5,0} child is measured
/// against 250, the frame takes 375 and reads 562.5.
///
/// Under a UIListLayout or a UIGridLayout the first stage measures the
/// children against the room instead: {1,0},{0.5,0} and {0.5,0},{0.75,0}
/// items and a 30 tall one with Padding 3 measure 661 (1.25 x 500 + 36), are
/// laid out in that (330.5 and 495.75 tall) and the frame reads 862.25,
/// whatever its own Size up to 661; two {1,0},{0.25,0} items measure 253,
/// are laid out 63.25 tall and leave the frame at 253. A Scale Padding of
/// the list is taken of the frame's own Size meanwhile ({0.1,0}: 10).
///
/// A child that sizes itself answers the first stage with its own first
/// stage; one that only holds others answers with what it holds, measured
/// in the room it has (see `held_measure`).
#[allow(clippy::too_many_arguments)]
fn automatic_size_in_room(
    ctx: &WorldRef,
    id: &str,
    shared_id: &Arc<str>,
    display: DisplayInfo,
    parent: Box2,
    position: ([f64; 2], [f64; 2]),
    anchor: [f64; 2],
    own_scale: f64,
    automatic: i64,
    base: Box2,
    (room, whole_room): ([f64; 2], [f64; 2]),
    text_node: bool,
    own_padding_id: Option<Arc<str>>,
    size_bounds: Option<([f64; 2], [f64; 2])>,
    children_range: (u32, u32),
    scratch: &mut LayoutScratch,
) -> Result<Box2, String> {
    // Asked by a measurement above: the first stage is the answer.
    let first_stage_only = scratch.measuring > 0;
    let memo_key = {
        let [p0, p1, p2, p3, p4] = area_key_bits(parent);
        let [b0, b1, b2, b3, b4] = area_key_bits(base);
        (
            Arc::clone(shared_id),
            [
                p0, p1, p2, p3, p4, b0, b1, b2, b3, b4,
                position.0[0].to_bits() ^ position.0[1].to_bits().rotate_left(17),
                position.1[0].to_bits() ^ position.1[1].to_bits().rotate_left(17),
                anchor[0].to_bits(),
                anchor[1].to_bits(),
                own_scale.to_bits(),
                automatic as u64,
                room[0].to_bits(),
                room[1].to_bits(),
                whole_room[0].to_bits(),
                whole_room[1].to_bits(),
                u64::from(first_stage_only),
            ],
        )
    };
    if let Some(b) = scratch.auto_memo.get(&memo_key) {
        // What the asker's box carries along is no part of the answer: a
        // list measures its items in boxes of its own (see
        // `apply_list_layout`).
        return Ok(Box2 { attached: base.attached, basis: base.basis, ..*b });
    }
    let reads_before = scratch.provisional_reads;
    // The text, laid out in the room the object has (see `automatic_room`
    // and `text_in_room`): what it takes is what the object grows to.
    let text = if text_node {
        Some(text_in_room(ctx, id, room, text_scale(base.scale), true)?)
    } else {
        None
    };
    let (arranged, own_props) = {
        let mods = scratch.modifiers.get(shared_id.as_ref()).unwrap();
        let arranged = mods.list_layout.is_some() || mods.grid_layout.is_some();
        (arranged, ensure_gui_props(ctx, id, shared_id, scratch))
    };
    let place = |b: &mut Box2| {
        b.x = parent.x + position.0[0] * parent.w + position.0[1] * parent.scale - anchor[0] * b.w;
        b.y = parent.y + position.1[0] * parent.h + position.1[1] * parent.scale - anchor[1] * b.h;
    };
    let grow_scale = if own_scale.is_finite() && own_scale > 0. { own_scale } else { 1. };
    // The padding's Offsets, [left, right, top, bottom]: all of it that a
    // measurement counts (PaddingTop {0.1,0} and PaddingBottom {0.2,0}
    // around a {1,0},{1.5,0} child leave the 100 tall frame taking 150).
    let mut edge = [0.; 4];
    if let Some(ref padding) = own_padding_id {
        for (side, name) in ["PaddingLeft", "PaddingRight", "PaddingTop", "PaddingBottom"].into_iter().enumerate() {
            edge[side] = read_udim(ctx, padding, name, 0., base.scale).unwrap_or(0.);
        }
    }
    let mut local = scratch.auto_boxes_pool.pop().unwrap_or_default();
    let result = (|| -> Result<Box2, String> {
        // First stage.
        let mut asked = [0.0f64; 2];
        scratch.measuring += 1;
        let measured = (|| -> Result<(), String> {
            if arranged {
                let mut candidate = base;
                if automatic & 1 != 0 {
                    candidate.w = whole_room[0] * grow_scale;
                }
                if automatic & 2 != 0 {
                    candidate.h = whole_room[1] * grow_scale;
                }
                place(&mut candidate);
                local.clear();
                local.insert(Arc::clone(shared_id), candidate);
                scratch.provisional.insert(Arc::clone(shared_id), candidate);
                let area = padded_container_area(ctx, id, shared_id, candidate, scratch);
                let held_gap = scratch.gap_basis.replace((Arc::clone(shared_id), [base.w, base.h]));
                let extent = lay_out_held(ctx, shared_id, display, children_range, area, &mut local, scratch);
                scratch.gap_basis = held_gap;
                asked = extent?;
                return Ok(());
            }
            // The object as large as its Size is of its room.
            let mut at_most = base;
            if let Some((sx, sy)) = own_props.size {
                let constraint = own_props.size_constraint;
                let across = if automatic & 1 != 0 { whole_room[0] } else { parent.w };
                let down = if automatic & 2 != 0 { whole_room[1] } else { parent.h };
                if automatic & 1 != 0 {
                    at_most.w = (sx[0] * (if constraint == 2 { down } else { across }) + sx[1] * parent.scale) * grow_scale;
                }
                if automatic & 2 != 0 {
                    at_most.h = (sy[0] * (if constraint == 1 { across } else { down }) + sy[1] * parent.scale) * grow_scale;
                }
            }
            let extent = [at_most.w.abs(), at_most.h.abs()];
            let mut candidate = box_with_content(ctx, own_padding_id.as_ref(), base, automatic, extent);
            place(&mut candidate);
            local.clear();
            local.insert(Arc::clone(shared_id), candidate);
            scratch.provisional.insert(Arc::clone(shared_id), candidate);
            // What it offers a child that holds others: its room.
            let mut offering = base;
            if automatic & 1 != 0 {
                offering.w = whole_room[0] * grow_scale;
            }
            if automatic & 2 != 0 {
                offering.h = whole_room[1] * grow_scale;
            }
            place(&mut offering);
            for idx in children_range.0..children_range.1 {
                let child = Arc::clone(&scratch.gui_children_arena[idx as usize]);
                let child_props = ensure_gui_props(ctx, &child, &child, scratch);
                if !child_props.visible {
                    continue;
                }
                let size = if child_props.automatic_size != 0 || holds_no_gui_object(ctx, &child, scratch) {
                    let b = box_for_scratch(ctx, &child, display, scratch, Some(&mut local), 0)?;
                    [b.w, b.h]
                } else {
                    held_measure(ctx, display, scratch, shared_id, offering, &child, automatic, 0)?
                };
                // Where its Offset puts it counts, its Scale does not.
                let start = match child_props.position {
                    Some((px, py)) => {
                        let anchor = layout_anchor(child_props.anchor);
                        [px[1] * base.scale - anchor[0] * size[0], py[1] * base.scale - anchor[1] * size[1]]
                    }
                    None => [0.; 2],
                };
                for axis in 0..2 {
                    let reach = start[axis] + size[axis];
                    if reach.is_finite() {
                        asked[axis] = asked[axis].max(reach);
                    }
                }
            }
            Ok(())
        })();
        scratch.measuring -= 1;
        measured?;
        let mut taken = base;
        if automatic & 1 != 0 {
            taken.w = taken.w.max(asked[0] + edge[0] + edge[1]);
        }
        if automatic & 2 != 0 {
            taken.h = taken.h.max(asked[1] + edge[2] + edge[3]);
        }
        if let Some(text) = text {
            if automatic & 1 != 0 {
                taken.w = taken.w.max(text[0] + edge[0] + edge[1]);
            }
            if automatic & 2 != 0 {
                taken.h = taken.h.max(text[1] + edge[2] + edge[3]);
            }
        }
        if let Some((min, max)) = size_bounds {
            taken.w = taken.w.clamp(min[0], max[0]);
            taken.h = taken.h.clamp(min[1], max[1]);
        }
        place(&mut taken);
        if first_stage_only {
            return Ok(taken);
        }
        // Second stage.
        local.clear();
        local.insert(Arc::clone(shared_id), taken);
        scratch.provisional.insert(Arc::clone(shared_id), taken);
        let area = padded_container_area(ctx, id, shared_id, taken, scratch);
        let covered = lay_out_held(ctx, shared_id, display, children_range, area, &mut local, scratch)?;
        let mut grown = taken;
        if automatic & 1 != 0 && covered[0].is_finite() {
            grown.w = grown.w.max(covered[0]);
        }
        if automatic & 2 != 0 && covered[1].is_finite() {
            grown.h = grown.h.max(covered[1]);
        }
        grown.grown = [grown.w - taken.w, grown.h - taken.h];
        place(&mut grown);
        Ok(grown)
    })();
    local.clear();
    scratch.auto_boxes_pool.push(local);
    scratch.provisional.remove(shared_id.as_ref());
    if let Ok(b) = &result {
        if scratch.provisional_reads == reads_before && scratch.auto_memo.len() < 65_536 {
            scratch.auto_memo.insert(memo_key, *b);
        }
    }
    result
}

/// Lays out what `shared_id` holds in `area`, its content area with its box
/// in `local`, and returns what that covers from the area's corner: a list's
/// or a grid's content size, else the furthest edge of a child.
fn lay_out_held(
    ctx: &WorldRef,
    shared_id: &Arc<str>,
    display: DisplayInfo,
    children_range: (u32, u32),
    area: Box2,
    local: &mut HashMap<Arc<str>, Box2>,
    scratch: &mut LayoutScratch,
) -> Result<[f64; 2], String> {
    let mut extent = [0.0f64; 2];
    let mut work = 0usize;
    for idx in children_range.0..children_range.1 {
        let child = Arc::clone(&scratch.gui_children_arena[idx as usize]);
        let child_props = ensure_gui_props(ctx, &child, &child, scratch);
        if !child_props.visible {
            continue;
        }
        work += 1;
        if work > 1_000_000 {
            return Err("automatic GUI measurement work limit exceeded".into());
        }
        let b = box_for_scratch(ctx, &child, display, scratch, Some(&mut *local), 0)?;
        // Measure authored layout, not the rotated screen projection.
        extent[0] = extent[0].max(b.x - area.x + b.w);
        extent[1] = extent[1].max(b.y - area.y + b.h);
    }
    let bits = area_key_bits(area);
    let measured = scratch.measuring > 0;
    let (list, grid) = {
        let mods = scratch.modifiers.get(shared_id.as_ref()).unwrap();
        (mods.list_layout.is_some(), mods.grid_layout.is_some())
    };
    let pass = scratch.pass;
    if list {
        let gap_bits = gap_key(scratch, shared_id);
        if let Some(entry) = scratch.solved_lists.iter().find(|entry| {
            entry.pass == pass
                && entry.parent_id.as_ref() == shared_id.as_ref()
                && entry.area_bits == bits
                && entry.measured == measured
                && entry.gap_bits == gap_bits
        }) {
            if entry.content.iter().all(|side| side.is_finite()) {
                extent = entry.content;
            }
        }
    } else if grid {
        if let Some(entry) = scratch.solved_grids.iter().find(|entry| {
            entry.pass == pass && entry.parent_id.as_ref() == shared_id.as_ref() && entry.area_bits == bits
        }) {
            if !entry.collapsed && entry.content.iter().all(|side| side.is_finite()) {
                extent = entry.content;
            }
        }
    }
    Ok(extent)
}

/// Puts `items`, which come in the order they joined their container, in
/// the order the layout `layout` keeps under SortOrder Custom (see
/// `layout_memory::sort_order_changes`).
fn custom_sort<T, I: AsRef<str>>(ctx: &WorldRef, layout: &str, items: &mut [T], id: impl Fn(&T) -> &I) {
    let Some(places) = ctx.borrow().gui_memory.custom_places(layout) else { return };
    items.sort_by_key(|item| places.get(id(item).as_ref()).copied().unwrap_or(usize::MAX));
}

fn area_key_bits(area: Box2) -> [u64; 5] {
    [
        area.x.to_bits(),
        area.y.to_bits(),
        area.w.to_bits(),
        area.h.to_bits(),
        area.scale.to_bits(),
    ]
}

/// What a Scale Padding of the list in `holder` is taken of while `holder`
/// is measured for its AutomaticSize (see `LayoutScratch::gap_basis`), as
/// part of what a solved list is remembered by; `None` outside that.
fn gap_key(scratch: &LayoutScratch, holder: &Arc<str>) -> Option<[u64; 2]> {
    match &scratch.gap_basis {
        Some((measured, basis)) if measured.as_ref() == holder.as_ref() => {
            Some([basis[0].to_bits(), basis[1].to_bits()])
        }
        _ => None,
    }
}

fn apply_list_layout(
    ctx: &WorldRef,
    parent_shared: &Arc<str>,
    layout: &str,
    id: &str,
    area: Box2,
    b: &mut Box2,
    scratch: &mut LayoutScratch,
) -> Result<(), String> {
    let area_bits = area_key_bits(area);
    let measured = scratch.measuring > 0;
    let gap_bits = gap_key(scratch, parent_shared);
    let pass = scratch.pass;
    if let Some(solved) = scratch.solved_lists.iter_mut().find(|entry| {
        entry.parent_id.as_ref() == parent_shared.as_ref()
            && entry.area_bits == area_bits
            && entry.measured == measured
            && entry.gap_bits == gap_bits
    }) {
        solved.pass = pass;
        if let Some((_, rect)) = solved.items.iter().find(|(item_id, _)| item_id.as_ref() == id) {
            b.x = rect[0];
            b.y = rect[1];
            b.w = rect[2];
            b.h = rect[3];
        }
        return Ok(());
    }
    let direction = read_enum(ctx, layout, "FillDirection", 1);
    if direction != 0 && direction != 1 {
        return Err("invalid UIListLayout.FillDirection".into());
    }
    let sort = read_enum(ctx, layout, "SortOrder", 0);
    let wraps = read_bool(ctx, layout, "Wraps", false);
    let horizontal = read_enum(ctx, layout, "HorizontalAlignment", 1);
    let vertical = read_enum(ctx, layout, "VerticalAlignment", 1);
    // While the object holding the list is measured for its AutomaticSize,
    // a Scale Padding is of the size the object has without it (see
    // `automatic_size_in_room`).
    let gap_extent = match &scratch.gap_basis {
        Some((holder, basis)) if holder.as_ref() == parent_shared.as_ref() => {
            basis[if direction == 0 { 0 } else { 1 }]
        }
        _ if direction == 0 => area.w,
        _ => area.h,
    };
    let pad = read_udim_any(ctx, layout, "Padding", gap_extent, area.scale).unwrap_or(0.);
    let main_flex = read_enum(
        ctx,
        layout,
        if direction == 0 {
            "HorizontalFlex"
        } else {
            "VerticalFlex"
        },
        0,
    );
    if !(0..=4).contains(&main_flex) {
        return Err("invalid UIListLayout flex mode".into());
    }
    let cross_flex_mode = read_enum(
        ctx,
        layout,
        if direction == 0 {
            "VerticalFlex"
        } else {
            "HorizontalFlex"
        },
        0,
    );
    let line_alignment = read_enum(ctx, layout, "ItemLineAlignment", 0);
    struct Item {
        id: Arc<str>,
        w: f64,
        h: f64,
        name: String,
        order: f64,
        min: [f64; 2],
        max: [f64; 2],
        grow: f64,
        shrink: f64,
        alignment: i64,
    }
    ensure_modifiers(ctx, parent_shared, parent_shared, scratch);
    let children_range = scratch
        .modifiers
        .get(parent_shared.as_ref())
        .unwrap()
        .gui_children_range;
    let mut items = Vec::with_capacity((children_range.1 - children_range.0) as usize);
    for idx in children_range.0..children_range.1 {
        let child = Arc::clone(&scratch.gui_children_arena[idx as usize]);
        let child_props = ensure_gui_props(ctx, &child, &child, scratch);
        if !child_props.visible {
            continue;
        }
        let (sx, sy) = child_props
            .size
            .ok_or_else(|| format!("UI list child {child} has no Size"))?;
        ensure_modifiers(ctx, &child, &child, scratch);
        let (own_scale, child_sc, child_flex_id, child_aspect) = {
            let m = scratch.modifiers.get(child.as_ref()).unwrap();
            (
                m.ui_scale,
                m.size_constraint,
                m.flex_item.clone(),
                m.aspect_constraint,
            )
        };
        if own_scale < 0. {
            return Err("invalid UIScale".into());
        }
        let scale = area.scale * own_scale;
        let constraint = child_props.size_constraint;
        // Signed, as for any GuiObject: a list steps back over an item with
        // a negative size (heights -20 then 30 from y 100 put the second at
        // y 80, AbsoluteContentSize 50, 10 on a real 0.751 client).
        let mut w = (sx[0] * (if constraint == 2 { area.h } else { area.w }) + sx[1] * area.scale)
            * own_scale;
        let mut h = (sy[0] * (if constraint == 1 { area.w } else { area.h }) + sy[1] * area.scale)
            * own_scale;
        let mut min = [0., 0.];
        let mut max = [f64::INFINITY; 2];
        if let Some(sc) = child_sc {
            let (bound_min, bound_max) = sc.bounds_at_scale(scale);
            min = bound_min;
            max = bound_max;
            w = w.clamp(min[0], max[0]);
            h = h.clamp(min[1], max[1]);
        }
        // An AutomaticSize item takes its content size in the list (Roblox
        // stacks the grown frame), not just its authored Size.
        if child_props.automatic_size != 0 && !class_is(ctx, &child, "ScrollingFrame") {
            if let Some((px, py)) = child_props.position {
                let display = DisplayInfo::from_world(&ctx.borrow());
                let base = Box2 { w, h, scale, attached: true, ..Box2::default() };
                if let Ok(grown) = automatic_size(
                    ctx,
                    &child,
                    &child,
                    display,
                    (parent_shared.as_ref(), area, area),
                    (px, py),
                    child_props.anchor,
                    own_scale,
                    child_props.automatic_size,
                    base,
                    scratch,
                ) {
                    w = grown.w;
                    h = grown.h;
                }
            }
        }
        if let Some(aspect) = child_aspect {
            apply_aspect_ratio_mod(aspect, &mut w, &mut h, true)?;
        }
        // UIFlexAlignment Fill grows every item alike and shrinks each in
        // proportion to its size (see the distribution below).
        let mut grow = if main_flex == 1 { 1. } else { 0. };
        let mut shrink = grow;
        let mut alignment = line_alignment;
        if alignment == 0 && cross_flex_mode != 0 {
            alignment = 4
        }
        if let Some(ref flex) = child_flex_id {
            grow = 0.;
            shrink = 0.;
            match read_enum(ctx, flex, "FlexMode", 0) {
                0 => {}
                1 => grow = 1.,
                2 => shrink = 1.,
                3 => {
                    grow = 1.;
                    shrink = 1.
                }
                4 => {
                    let world = ctx.borrow();
                    grow = read_prop_parsed(&world, flex, "GrowRatio", number_any).unwrap_or(0.);
                    shrink = read_prop_parsed(&world, flex, "ShrinkRatio", number_any).unwrap_or(0.);
                }
                _ => return Err("invalid UIFlexItem.FlexMode".into()),
            }
            let own_alignment = read_enum(ctx, flex, "ItemLineAlignment", 0);
            if own_alignment != 0 {
                alignment = own_alignment;
            }
        }
        if child_aspect.is_some() {
            min = [w, h];
            max = [w, h];
        }
        let name = if sort == 0 {
            header_name_string(ctx, &child)
        } else {
            String::new()
        };
        let order = child_props.layout_order;
        items.push(Item {
            id: child,
            w,
            h,
            name,
            order,
            min,
            max,
            grow,
            shrink,
            alignment,
        });
    }
    items.sort_by(|a, b| match sort {
        0 => a.name.cmp(&b.name),
        2 => a
            .order
            .partial_cmp(&b.order)
            .unwrap_or(std::cmp::Ordering::Equal),
        _ => std::cmp::Ordering::Equal,
    });
    if sort == 1 {
        custom_sort(ctx, layout, &mut items, |item| &item.id);
    }
    // A ratio that is negative, NaN or infinite stops the whole list from
    // growing (or shrinking), the items with good ratios too. Two 50 wide
    // items in a 200 wide list with GrowRatio 2 and 1 read 116.666672 and
    // 83.3333359 wide; with -1, NaN or an infinity for the first, both stay
    // 50, and two 150 wide ones stay 150 for such a ShrinkRatio (real 0.751
    // client, 24 Dec 2026, probe gui10).
    let bad = |ratio: f64| !(ratio.is_finite() && ratio >= 0.);
    if items.iter().any(|item| bad(item.grow)) {
        items.iter_mut().for_each(|item| item.grow = 0.);
    }
    if items.iter().any(|item| bad(item.shrink)) {
        items.iter_mut().for_each(|item| item.shrink = 0.);
    }
    // A list with a number in it that is no number places nothing: each
    // item keeps the position it had (0, 0, the screen's corner, if it never
    // had one) and takes its own size unless that is the NaN. Read on a real
    // 0.751 client, 24 Dec 2026 (probes gui1 and gui2), for 10x20 and 10x30
    // items in a 200x200 list: with a {0,10},{inf,0} first item they read 0,
    // -58 10, INF and 0, -58 10, 30; with {0,10},{nan,0}, 0, -58 0, 0 and 0,
    // -58 10, 30; the same with an {inf,0} wide item or a NaN Padding. See
    // `list_content_size` for what AbsoluteContentSize reads then.
    if !pad.is_finite() || items.iter().any(|item| !(item.w.is_finite() && item.h.is_finite())) {
        let mut solved_items = Vec::with_capacity(items.len());
        for item in &items {
            if item.id.as_ref() == id {
                b.w = item.w;
                b.h = item.h;
                b.x = f64::NAN;
                b.y = f64::NAN;
            }
            solved_items.push((Arc::clone(&item.id), [f64::NAN, f64::NAN, item.w, item.h]));
        }
        if scratch.solved_lists.len() >= MAX_SOLVED {
            scratch.solved_lists.remove(0);
        }
        // Nothing to place is no content, whatever the Padding.
        let content = if solved_items.is_empty() { [0.; 2] } else { [f64::NAN; 2] };
        scratch.solved_lists.push(SolvedListEntry {
            parent_id: Arc::clone(parent_shared),
            area_bits,
            measured,
            gap_bits,
            pass,
            items: solved_items,
            content,
        });
        return Ok(());
    }
    let main = if direction == 0 { area.w } else { area.h };
    let cross = if direction == 0 { area.h } else { area.w };
    let mut lines: Vec<Vec<usize>> = Vec::new();
    let mut line = Vec::new();
    let mut used = 0.;
    for i in 0..items.len() {
        let size = if direction == 0 {
            items[i].w
        } else {
            items[i].h
        };
        let next = used + if line.is_empty() { 0. } else { pad } + size;
        if wraps && !line.is_empty() && next > main {
            lines.push(std::mem::take(&mut line));
            used = 0.;
        }
        used += if line.is_empty() { 0. } else { pad } + size;
        line.push(i);
    }
    if !line.is_empty() {
        lines.push(line)
    }
    // Room over is shared out by GrowRatio; room short is taken off by
    // ShrinkRatio times the item's size. Each share is 32-bit arithmetic,
    // `size + room * (weight / weights)`. Read on a real 0.751 client, 24 Dec
    // 2026 (probes gui10 and gui11): three 50 wide items with GrowRatio 1, 2
    // and 3 in 400 read 91.6666718, 133.333344 and 175; items 100, 250 and
    // 150 wide with ShrinkRatio 1, 2 and 3 read 90.4761887, 202.380951 and
    // 107.142853 (not 83.3, 216.7 and 100); under HorizontalFlex Fill items
    // 30, 60 and 90 wide with Padding 7 read 98.6666718, 128.666672 and
    // 158.666672 in 400 and 14.333333, 28.666666 and 43 in 100.
    let mut line_shares: Vec<Option<(f32, Vec<f32>)>> = Vec::with_capacity(lines.len());
    for line in &lines {
        let axis = if direction == 0 { 0 } else { 1 };
        let size_of = |item: &Item| if axis == 0 { item.w } else { item.h };
        let basis: Vec<f64> = line.iter().map(|i| size_of(&items[*i])).collect();
        let total = basis.iter().sum::<f64>();
        let minimum_edges = if main_flex == 2 {
            pad
        } else if main_flex == 4 {
            2. * pad
        } else {
            0.
        };
        let mut delta = main - total - pad * (line.len().saturating_sub(1) as f64) - minimum_edges;
        let mut shares = None;
        for round in 0..line.len() {
            if delta.abs() < 1e-9 {
                break;
            }
            let growing = delta > 0.;
            let weights: Vec<f64> = line
                .iter()
                .zip(&basis)
                .map(|(i, basis)| {
                    let item = &items[*i];
                    let current = size_of(item);
                    let (lo, hi) = (item.min[axis], item.max[axis]);
                    if growing && current < hi {
                        item.grow
                    } else if !growing && current > lo {
                        item.shrink * basis.max(0.)
                    } else {
                        0.
                    }
                })
                .collect();
            let weight = weights.iter().sum::<f64>();
            if weight <= 0. {
                break;
            }
            let mut consumed = 0.;
            let mut clamped = false;
            for (i, rate) in line.iter().zip(&weights) {
                if *rate <= 0. {
                    continue;
                }
                let item = &mut items[*i];
                let current = if axis == 0 { item.w } else { item.h };
                let (lo, hi) = (item.min[axis], item.max[axis]);
                let share = delta as f32 * (*rate as f32 / weight as f32);
                let wanted = f64::from(current as f32 + share);
                let next = wanted.clamp(lo, hi);
                clamped |= next != wanted;
                consumed += next - current;
                if axis == 0 {
                    item.w = next
                } else {
                    item.h = next
                }
            }
            // One round with nothing held at a bound: where each item
            // starts follows from the weights before it (see below).
            shares = (round == 0 && !clamped).then(|| {
                let mut before = 0f32;
                let fractions: Vec<f32> = weights
                    .iter()
                    .map(|rate| {
                        let fraction = before / weight as f32;
                        before += *rate as f32;
                        fraction
                    })
                    .collect();
                (delta as f32, fractions)
            });
            delta -= consumed;
            if consumed.abs() < 1e-9 || !clamped {
                break;
            }
        }
        line_shares.push(shares.map(|(room, fractions)| {
            let mut start = 0f64;
            let starts: Vec<f32> = fractions
                .iter()
                .zip(&basis)
                .map(|(fraction, basis)| {
                    let at = start as f32 + room * fraction;
                    start += basis + pad;
                    at
                })
                .collect();
            (room, starts)
        }));
    }
    let mut line_cross: Vec<f64> = lines
        .iter()
        .map(|line| {
            line.iter()
                .map(|i| {
                    if direction == 0 {
                        items[*i].h
                    } else {
                        items[*i].w
                    }
                })
                .fold(0., f64::max)
        })
        .collect();
    let cross_available = if direction == 0 { area.h } else { area.w };
    let cross_flex = cross_flex_mode;
    if cross_flex == 1 && !line_cross.is_empty() {
        let count = line_cross.len();
        let free = cross_available - line_cross.iter().sum::<f64>() - pad * (count - 1) as f64;
        if free > 0. {
            let share = free / count as f64;
            for size in &mut line_cross {
                *size += share;
            }
        }
    }
    let cross_align = if direction == 0 { vertical } else { horizontal };
    let (cross_gap, cross_edge) = match cross_flex {
        2 => (
            pad.max(
                (cross_available - line_cross.iter().sum::<f64>()) / line_cross.len().max(1) as f64,
            ),
            pad.max(
                (cross_available - line_cross.iter().sum::<f64>()) / line_cross.len().max(1) as f64,
            ) * 0.5,
        ),
        3 if line_cross.len() > 1 => (
            pad.max(
                (cross_available - line_cross.iter().sum::<f64>()) / (line_cross.len() - 1) as f64,
            ),
            0.,
        ),
        4 => (
            pad.max(
                (cross_available - line_cross.iter().sum::<f64>()) / (line_cross.len() + 1) as f64,
            ),
            pad.max(
                (cross_available - line_cross.iter().sum::<f64>()) / (line_cross.len() + 1) as f64,
            ),
        ),
        _ => (pad, 0.),
    };
    let total_cross = line_cross.iter().sum::<f64>()
        + cross_gap * line_cross.len().saturating_sub(1) as f64
        + cross_edge * 2.;
    let group_cross = match cross_align {
        0 => (cross - total_cross) * 0.5,
        1 => 0.,
        _ => cross - total_cross,
    } + cross_edge;
    let mut cross_offset = group_cross;
    let mut solved_items = Vec::with_capacity(items.len());
    let mut content_main = 0f64;
    let content_cross =
        line_cross.iter().sum::<f64>() + cross_gap * line_cross.len().saturating_sub(1) as f64;
    for (line_idx, line) in lines.iter().enumerate() {
        let item_sum = line
            .iter()
            .map(|i| {
                if direction == 0 {
                    items[*i].w
                } else {
                    items[*i].h
                }
            })
            .sum::<f64>();
        let (flow_gap, edge) = match main_flex {
            2 => (
                pad.max((main - item_sum) / line.len().max(1) as f64),
                pad.max((main - item_sum) / line.len().max(1) as f64) * 0.5,
            ),
            3 if line.len() > 1 => (pad.max((main - item_sum) / (line.len() - 1) as f64), 0.),
            4 => (
                pad.max((main - item_sum) / (line.len() + 1) as f64),
                pad.max((main - item_sum) / (line.len() + 1) as f64),
            ),
            _ => (pad, 0.),
        };
        let sum = item_sum + flow_gap * line.len().saturating_sub(1) as f64 + edge * 2.;
        // The room a flex mode spreads between items is no content: 10 and
        // 40 wide items with Padding 4 read 54 across with SpaceEvenly in a
        // 200 wide list, and 200 once Fill has grown them (real 0.751
        // client, 24 Dec 2026, probe gui5).
        content_main = content_main.max(item_sum + pad * line.len().saturating_sub(1) as f64);
        let main_align = if direction == 0 { horizontal } else { vertical };
        let main_offset = if main_flex >= 2 && !(main_flex == 3 && line.len() == 1) {
            edge
        } else {
            match main_align {
                0 => (main - sum) * 0.5,
                1 => 0.,
                _ => main - sum,
            }
        };
        let mut cursor = main_offset;
        // Flexed items start where the sizes before them and their share of
        // the room put them, not at the sum of the flexed sizes: after 50
        // wide items grown to 91.6666718 and 133.333344 the third reads 225,
        // not 225.000015 (real 0.751 client, 24 Dec 2026, probe gui11).
        let starts = line_shares[line_idx].as_ref().filter(|_| main_flex <= 1).map(|(_, starts)| starts);
        for (place, i) in line.iter().enumerate() {
            if let Some(starts) = starts {
                cursor = main_offset + f64::from(starts[place]);
            }
            let item = &items[*i];
            let mut item_w = item.w;
            let mut item_h = item.h;
            if item.alignment == 4 {
                let axis = if direction == 0 { 1 } else { 0 };
                let requested = line_cross[line_idx];
                let stretched = requested.clamp(item.min[axis], item.max[axis]);
                if direction == 0 {
                    item_h = stretched
                } else {
                    item_w = stretched
                }
            }
            let size = if direction == 0 { item_w } else { item_h };
            let child_cross = if direction == 0 { item_h } else { item_w };
            let free = line_cross[line_idx] - child_cross;
            let cross_align = if direction == 0 { vertical } else { horizontal };
            let cross_item = match item.alignment {
                0 => match cross_align {
                    0 => free * 0.5,
                    1 => 0.,
                    _ => free,
                },
                2 => free * 0.5,
                3 => free,
                4 => 0.,
                _ => 0.,
            };
            // AnchorPoint does nothing in a list: 10x20 and 10x30 items
            // with AnchorPoint 0.5, 0.5 and 1, 1 read 10, -38 and 10, -18 in
            // a frame at 10, -38 (real 0.751 client, 24 Dec 2026, probe
            // gui3). The same holds in a grid (probe gui4).
            let (ix, iy) = if direction == 0 {
                (area.x + cursor, area.y + cross_offset + cross_item)
            } else {
                (area.x + cross_offset + cross_item, area.y + cursor)
            };
            if item.id.as_ref() == id {
                b.w = item_w;
                b.h = item_h;
                b.x = ix;
                b.y = iy;
            }
            solved_items.push((Arc::clone(&item.id), [ix, iy, item_w, item_h]));
            cursor += size + flow_gap;
        }
        cross_offset += line_cross[line_idx] + cross_gap;
    }
    if scratch.solved_lists.len() >= MAX_SOLVED {
        scratch.solved_lists.remove(0);
    }
    // Nothing to place is no content (the sums above come to -0.0 or to
    // less than nothing by the Padding).
    let content = if solved_items.is_empty() {
        [0.; 2]
    } else if direction == 0 {
        [content_main, content_cross]
    } else {
        [content_cross, content_main]
    };
    scratch.solved_lists.push(SolvedListEntry {
        parent_id: Arc::clone(parent_shared),
        area_bits,
        measured,
        gap_bits,
        pass,
        items: solved_items,
        content,
    });
    Ok(())
}

/// One side of a grid cell, in pixels. A cell is never under one pixel: a
/// {0.22,0},{0.22,0} grid in a 0x0 ScrollingFrame reads AbsoluteCellSize 1, 1
/// (and content 1, 1) on a real 0.751 client, 23 Dec 2026. A NaN or an
/// infinite side is one pixel too: CellSize {nan,0},{0,20} and {inf,0},{0,20}
/// read AbsoluteCellSize 1, 20 (24 Dec 2026, probes gui2 and gui8). The
/// engine keeps it as a 32-bit float: {0.6,0} of 200 is 120.000008.
fn grid_cell_side(udim: [f64; 2], extent: f64, scale: f64) -> f64 {
    let side = f64::from((udim[0] * extent + udim[1] * scale) as f32);
    if side.is_finite() {
        side.max(1.)
    } else {
        1.
    }
}

/// CellSize and CellPadding of the grid `layout`, in pixels in `area`.
fn grid_cell_and_padding(ctx: &WorldRef, layout: &str, area: Box2) -> Result<([f64; 2], [f64; 2]), String> {
    let world = ctx.borrow();
    let udim2 = |key: &str, default: f64| -> Option<([f64; 2], [f64; 2])> {
        match read_prop_parsed(&world, layout, key, udim2_any) {
            Some(v) => Some(v),
            None if read_prop_parsed(&world, layout, key, |_| Some(())).is_some() => None,
            None => Some(([0., default], [0., default])),
        }
    };
    let (cell_x, cell_y) = if world.nodes.contains_key(layout) { udim2("CellSize", 100.) } else { None }
        .ok_or("invalid grid CellSize")?;
    let (pad_x, pad_y) = udim2("CellPadding", 5.).ok_or("invalid grid CellPadding")?;
    // A NaN CellPadding puts one cell in each line and leaves the cells no
    // place along it: two 50x20 cells in a frame at 10, -38 read 0, -38 and
    // 0, -13 (real 0.751 client, 24 Dec 2026, probes gui1 and gui2). An
    // infinite one is taken the same way.
    let gap = |udim: [f64; 2], extent: f64| {
        let gap = f64::from((udim[0] * extent + udim[1] * area.scale) as f32);
        if gap.is_finite() {
            gap
        } else {
            f64::NAN
        }
    };
    Ok((
        [grid_cell_side(cell_x, area.w, area.scale), grid_cell_side(cell_y, area.h, area.scale)],
        [gap(pad_x, area.w), gap(pad_y, area.h)],
    ))
}

/// Lays the grid `layout` of `parent_shared` out in `area` (its padded
/// content area) and returns where the answer is in `scratch.solved_grids`.
///
/// Read on a real 0.751 client, 24 Dec 2026 (probes gui6 and gui8), for
/// 50x20 cells 5 apart in a 200x200 frame at 10, -38:
///
/// - A cell whose UISizeConstraint asks for more than a cell spans as many
///   cells as hold its MinSize, each way, and is then exactly its MinSize:
///   MinSize 60, 30 takes 2x2 cells and reads 60, 30; MinSize 0, 30 takes 1x2
///   and reads 0, 30; 105 wide takes two columns and 106 three. One that
///   spans nothing is the cell, held to MinSize and MaxSize (MaxSize 30, 10
///   reads 30, 10). With a UIAspectRatioConstraint it spans nothing and the
///   UISizeConstraint does nothing (MinSize 120, 0 and AspectRatio 1: 20, 20).
/// - Cells are handed out in order along the line and never go back: a cell
///   that does not fit what is left of its line starts the next one, and the
///   cells it left free stay free. After a 3-column cell in line 2, the next
///   plain cell starts line 3. Cells a taller one covers in later lines are
///   skipped.
/// - A span wider than the line still gets its cells: MinSize 500, 0 makes
///   the grid 10 columns (AbsoluteCellCount 10, 2 and content 545, 45), in a
///   container that fits one column and with FillDirectionMaxCells 2 alike.
/// - AbsoluteCellCount is the columns and rows in use, spans included.
/// - A line holds one cell when cell and padding come to nothing or less
///   along it (CellPadding {0,-60}: three rows). When they come to exactly
///   nothing, AbsoluteContentSize, AbsoluteCellCount and AbsoluteCellSize all
///   read 0, 0 and every cell sits at the start.
fn solve_grid_layout(
    ctx: &WorldRef,
    parent_shared: &Arc<str>,
    layout: &str,
    area: Box2,
    scratch: &mut LayoutScratch,
) -> Result<usize, String> {
    let area_bits = area_key_bits(area);
    if let Some(found) = scratch
        .solved_grids
        .iter()
        .position(|entry| entry.parent_id.as_ref() == parent_shared.as_ref() && entry.area_bits == area_bits)
    {
        scratch.solved_grids[found].pass = scratch.pass;
        return Ok(found);
    }
    let (cell, pad) = grid_cell_and_padding(ctx, layout, area)?;
    let vertical = read_enum(ctx, layout, "FillDirection", 0) == 1;
    let corner = read_enum(ctx, layout, "StartCorner", 0);
    // A new UIGridLayout sorts by Name, as the other layouts do.
    let sort = read_enum(ctx, layout, "SortOrder", 0);
    let limit = read_f64(ctx, layout, "FillDirectionMaxCells", 0.);
    struct Item {
        id: Arc<str>,
        name: String,
        order: f64,
        /// Cells spanned, as [columns, rows].
        span: [usize; 2],
    }
    ensure_modifiers(ctx, parent_shared, parent_shared, scratch);
    let children_range = scratch.modifiers.get(parent_shared.as_ref()).unwrap().gui_children_range;
    let mut items = Vec::with_capacity((children_range.1 - children_range.0) as usize);
    // The most cells one item spans each way.
    const MAX_SPAN: f64 = 4_096.;
    for idx in children_range.0..children_range.1 {
        let child = Arc::clone(&scratch.gui_children_arena[idx as usize]);
        let child_props = ensure_gui_props(ctx, &child, &child, scratch);
        if !child_props.visible {
            continue;
        }
        ensure_modifiers(ctx, &child, &child, scratch);
        let (own_scale, child_sc, child_aspect) = {
            let m = scratch.modifiers.get(child.as_ref()).unwrap();
            (m.ui_scale, m.size_constraint, m.aspect_constraint)
        };
        let mut span = [1usize; 2];
        if let (Some(sc), None) = (child_sc, child_aspect) {
            let (min, _) = sc.bounds_at_scale(area.scale * own_scale);
            for axis in 0..2 {
                let stride = cell[axis] + pad[axis];
                if min[axis] > cell[axis] && stride > 0. {
                    let cells = ((min[axis] + pad[axis]) / stride).ceil();
                    if cells.is_finite() {
                        span[axis] = cells.clamp(1., MAX_SPAN) as usize;
                    }
                }
            }
        }
        let name = if sort == 0 { header_name_string(ctx, &child) } else { String::new() };
        items.push(Item { id: child, name, order: child_props.layout_order, span });
    }
    match sort {
        0 => items.sort_by(|a, b| a.name.cmp(&b.name)),
        2 => items.sort_by(|a, b| a.order.partial_cmp(&b.order).unwrap_or(std::cmp::Ordering::Equal)),
        _ => custom_sort(ctx, layout, &mut items, |item| &item.id),
    }
    let (main, cross) = if vertical { (1, 0) } else { (0, 1) };
    let extent = if vertical { area.h } else { area.w };
    let stride = cell[main] + pad[main];
    let mut capacity = if stride > 0. {
        // `max` drops a NaN extent.
        ((extent + pad[main]) / stride).floor().max(1.).min(1e9) as usize
    } else {
        1
    };
    if limit >= 1. {
        capacity = capacity.min(limit.min(1e9) as usize);
    }
    // Cells of later lines that a taller item covers, as [main start, main
    // end, cross start, cross end].
    let mut tall: Vec<[usize; 4]> = Vec::new();
    let mut used = [0usize; 2];
    let (mut at, mut line) = (0usize, 0usize);
    let mut placed = Vec::with_capacity(items.len());
    let mut work = 0usize;
    for item in items {
        let (along, across) = (item.span[main], item.span[cross]);
        loop {
            work += 1;
            if at > 0 && at + along > capacity {
                at = 0;
                line += 1;
                continue;
            }
            let blocker = tall
                .iter()
                .find(|r| r[0] < at + along && at < r[1] && r[2] < line + across && line < r[3])
                .map(|r| r[1]);
            match blocker {
                // Laid out anyway rather than searched for without end.
                Some(end) if work < 1_000_000 => {
                    at = end;
                    if at >= capacity {
                        at = 0;
                        line += 1;
                    }
                }
                _ => break,
            }
        }
        if across > 1 && tall.len() < 4_096 {
            tall.retain(|r| r[3] > line);
            tall.push([at, at + along, line, line + across]);
        }
        let mut first = [0usize; 2];
        first[main] = at;
        first[cross] = line;
        used[main] = used[main].max(at + along);
        used[cross] = used[cross].max(line + across);
        placed.push((item.id, first, item.span));
        at += along;
    }
    let length = |axis: usize| {
        if used[axis] == 0 {
            0.
        } else {
            (used[axis] as f64 - 1.) * (cell[axis] + pad[axis]) + cell[axis]
        }
    };
    let content = [length(0), length(1)];
    let h_align = read_enum(ctx, layout, "HorizontalAlignment", 1);
    let v_align = read_enum(ctx, layout, "VerticalAlignment", 1);
    let align = |mode: i64, free: f64| match mode {
        0 => free * 0.5,
        2 => free,
        _ => 0.,
    };
    let entry = SolvedGridEntry {
        parent_id: Arc::clone(parent_shared),
        area_bits,
        pass: scratch.pass,
        cell,
        pad,
        offset: [align(h_align, area.w - content[0]), align(v_align, area.h - content[1])],
        used,
        corner,
        items: placed,
        content,
        collapsed: stride == 0.,
    };
    if scratch.solved_grids.len() >= MAX_SOLVED {
        scratch.solved_grids.remove(0);
    }
    scratch.solved_grids.push(entry);
    Ok(scratch.solved_grids.len() - 1)
}

/// The box of the grid item `id`. A cell sits in the middle of the cells it
/// takes, whatever its size came out as and whatever its AnchorPoint: with a
/// UIScale of 2 a 50x20 cell at 10, -38 reads -15, -48 100, 40, and MinSize
/// 120, 0 over three columns (160 wide) reads 30, -28 120, 0. StartCorner
/// turns the cell an item starts in around, and its span still runs right
/// and down from there: that three-column item reads 140, -3 from
/// BottomRight (real 0.751 client, 24 Dec 2026, probes gui6 and gui8).
///
/// The engine works the middle out in 32-bit floats from the container's
/// corner, counted from the screen's (`raw` is where that is): 120.000008
/// wide cells in a frame at 10 read 9.99999619, and the second row of them
/// 87.0000153.
#[allow(clippy::too_many_arguments)]
fn apply_grid_layout(
    ctx: &WorldRef,
    parent_shared: &Arc<str>,
    layout: &str,
    id: &str,
    own_sc: Option<UiSizeConstraintMod>,
    own_aspect: Option<UiAspectRatioMod>,
    area: Box2,
    raw: impl Fn() -> [f64; 2],
    b: &mut Box2,
    scratch: &mut LayoutScratch,
) -> Result<(), String> {
    let solved = solve_grid_layout(ctx, parent_shared, layout, area, scratch)?;
    let entry = &scratch.solved_grids[solved];
    let Some((_, first, span)) = entry.items.iter().find(|(item_id, ..)| item_id.as_ref() == id) else {
        return Ok(());
    };
    let own = b.scale / area.scale.max(f64::MIN_POSITIVE);
    let mut size = [entry.cell[0] * own, entry.cell[1] * own];
    if let Some(aspect) = own_aspect {
        let [w, h] = &mut size;
        apply_aspect_ratio_mod(aspect, w, h, false)?;
    } else if let Some(sc) = own_sc {
        let (min, max) = sc.bounds_at_scale(b.scale);
        size = if *span == [1, 1] {
            [size[0].clamp(min[0], max[0]), size[1].clamp(min[1], max[1])]
        } else {
            min
        };
    }
    let start = [area.x, area.y];
    // Halves and whole pixels come out the same in 32 and 64 bits.
    let even = |v: f64| (v * 2.).fract() == 0. && v.abs() < 4_194_304.;
    let mut origin = None;
    let mut place = [0f64; 2];
    for axis in 0..2 {
        let stride = entry.cell[axis] + entry.pad[axis];
        let turned = entry.corner & (1 << axis) != 0;
        let index = if entry.collapsed {
            0
        } else if turned {
            entry.used[axis].saturating_sub(first[axis] + 1)
        } else {
            first[axis]
        };
        let taken = span[axis] as f64 * entry.cell[axis] + (span[axis] as f64 - 1.) * entry.pad[axis];
        let (offset, half, half_taken) = (entry.offset[axis], size[axis] * 0.5, taken * 0.5);
        place[axis] = if [start[axis], offset, stride, half, half_taken].into_iter().all(even) {
            start[axis] + offset + index as f64 * stride + half_taken - half
        } else {
            let raw = *origin.get_or_insert_with(&raw);
            let from = (start[axis] - raw[axis]) as f32;
            let middle = from + ((offset as f32 + index as f32 * stride as f32) + half_taken as f32);
            f64::from(middle - half as f32) + raw[axis]
        };
    }
    [b.x, b.y] = place;
    [b.w, b.h] = size;
    b.rotation = 0.;
    Ok(())
}

fn resolve_gui_child_size_for_layout(
    ctx: &WorldRef,
    container: &str,
    child: &Arc<str>,
    display: DisplayInfo,
    area: Box2,
    scratch: &mut LayoutScratch,
) -> Result<(f64, f64), String> {
    let child_props = ensure_gui_props(ctx, child, child, scratch);
    let (sx, sy) = child_props
        .size
        .ok_or_else(|| format!("GUI Size unavailable for {}", class(ctx, child)))?;
    let (px, py) = child_props
        .position
        .ok_or_else(|| format!("GUI Position unavailable for {}", class(ctx, child)))?;
    ensure_modifiers(ctx, child, child, scratch);
    let (own_scale, own_sc, own_aspect) = {
        let m = scratch.modifiers.get(child.as_ref()).unwrap();
        (m.ui_scale, m.size_constraint, m.aspect_constraint)
    };
    if own_scale < 0. || !own_scale.is_finite() {
        return Err("invalid UIScale".into());
    }
    let constraint = child_props.size_constraint;
    let mut b = Box2 {
        w: (sx[0] * (if constraint == 2 { area.h } else { area.w }) + sx[1] * area.scale)
            .max(0.)
            * own_scale,
        h: (sy[0] * (if constraint == 1 { area.w } else { area.h }) + sy[1] * area.scale)
            .max(0.)
            * own_scale,
        scale: area.scale * own_scale,
        attached: true,
        ..Box2::default()
    };
    if let Some(sc) = own_sc {
        let (min, max) = sc.bounds_at_scale(b.scale);
        b.w = b.w.clamp(min[0], max[0]);
        b.h = b.h.clamp(min[1], max[1]);
    }
    if child_props.automatic_size != 0 {
        b = automatic_size(
            ctx,
            child,
            child,
            display,
            (container, area, area),
            (px, py),
            child_props.anchor,
            own_scale,
            child_props.automatic_size,
            b,
            scratch,
        )?;
    }
    if let Some(aspect) = own_aspect {
        apply_aspect_ratio_mod(aspect, &mut b.w, &mut b.h, true)?;
    }
    Ok((b.w, b.h))
}

#[allow(clippy::too_many_arguments)]
fn apply_page_layout(
    ctx: &WorldRef,
    parent_shared: &Arc<str>,
    layout: &str,
    id: &str,
    display: DisplayInfo,
    area: Box2,
    b: &mut Box2,
    scratch: &mut LayoutScratch,
) -> Result<(), String> {
    let area_bits = area_key_bits(area);
    let pass = scratch.pass;
    if let Some(solved) = scratch
        .solved_pages
        .iter_mut()
        .find(|entry| entry.parent_id.as_ref() == parent_shared.as_ref() && entry.area_bits == area_bits)
    {
        solved.pass = pass;
        if let Some((_, rect)) = solved.items.iter().find(|(item_id, _)| item_id.as_ref() == id) {
            b.x = rect[0];
            b.y = rect[1];
            b.w = rect[2];
            b.h = rect[3];
            b.rotation = 0.;
        }
        return Ok(());
    }
    let direction = read_enum(ctx, layout, "FillDirection", 0);
    if direction != 0 && direction != 1 {
        return Err("invalid UIPageLayout.FillDirection".into());
    }
    let sort = read_enum(ctx, layout, "SortOrder", 0);
    let h_align = read_enum(ctx, layout, "HorizontalAlignment", 1);
    let v_align = read_enum(ctx, layout, "VerticalAlignment", 1);
    let pad = read_udim(
        ctx,
        layout,
        "Padding",
        if direction == 0 { area.w } else { area.h },
        area.scale,
    )
    .unwrap_or(0.);

    struct PageItem {
        id: Arc<str>,
        w: f64,
        h: f64,
        name: String,
        order: f64,
    }

    ensure_modifiers(ctx, parent_shared, parent_shared, scratch);
    let children_range = scratch
        .modifiers
        .get(parent_shared.as_ref())
        .unwrap()
        .gui_children_range;
    let mut items = Vec::with_capacity((children_range.1 - children_range.0) as usize);
    for idx in children_range.0..children_range.1 {
        let child = Arc::clone(&scratch.gui_children_arena[idx as usize]);
        let child_props = ensure_gui_props(ctx, &child, &child, scratch);
        if !child_props.visible {
            continue;
        }
        let (w, h) =
            resolve_gui_child_size_for_layout(ctx, parent_shared, &child, display, area, scratch)?;
        let name = if sort == 0 {
            header_name_string(ctx, &child)
        } else {
            String::new()
        };
        items.push(PageItem {
            id: child,
            w,
            h,
            name,
            order: child_props.layout_order,
        });
    }
    items.sort_by(|a, b| match sort {
        0 => a.name.cmp(&b.name),
        2 => a
            .order
            .partial_cmp(&b.order)
            .unwrap_or(std::cmp::Ordering::Equal),
        _ => std::cmp::Ordering::Equal,
    });
    if sort == 1 {
        custom_sort(ctx, layout, &mut items, |item| &item.id);
    }

    let mut solved_items = Vec::with_capacity(items.len());
    let mut content = [0f64; 2];
    if !items.is_empty() {
        let active_idx = {
            let world = ctx.borrow();
            if !world.nodes.is_materialized(layout) {
                0
            } else {
                let saved_id = read_prop_parsed(&world, layout, "__rove_current_page", |v| {
                    v.as_str().map(str::to_owned)
                });
                if let Some(ref sid) = saved_id {
                    if let Some(pos) = items.iter().position(|it| it.id.as_ref() == sid.as_str()) {
                        pos
                    } else {
                        let saved_idx = read_prop_parsed(
                            &world,
                            layout,
                            "__rove_current_page_index",
                            Json::as_u64,
                        )
                        .unwrap_or(0) as usize;
                        saved_idx.min(items.len() - 1)
                    }
                } else {
                    0
                }
            }
        };

        // Each page has the container's whole extent to itself, whatever its
        // own size, and is aligned inside that: 50x20 and 60x30 pages in a
        // 200x200 frame with PaddingLeft 10 and PaddingTop 7 sit 190 apart,
        // at 20, -31 and 210, -31, and AbsoluteContentSize reads 380, 193
        // (real 0.751 client, 24 Dec 2026, probe gui5).
        let align_offset = |mode: i64, free: f64| match mode {
            0 => free * 0.5,
            2 => free,
            _ => 0.0,
        };
        let main_align = if direction == 0 { h_align } else { v_align };
        let cross_align = if direction == 0 { v_align } else { h_align };
        let area_main = if direction == 0 { area.w } else { area.h };
        let area_cross = if direction == 0 { area.h } else { area.w };
        let stride = area_main + pad;
        let pages = items.len() as f64;
        let content_main = pages * area_main + (pages - 1.) * pad;
        content = if direction == 0 {
            [content_main, area_cross]
        } else {
            [area_cross, content_main]
        };

        for (i, item) in items.iter().enumerate() {
            let main_size = if direction == 0 { item.w } else { item.h };
            let main_pos = (i as f64 - active_idx as f64) * stride
                + align_offset(main_align, area_main - main_size);
            let cross_size = if direction == 0 { item.h } else { item.w };
            let cross_pos = align_offset(cross_align, area_cross - cross_size);
            let (ix, iy) = if direction == 0 {
                (area.x + main_pos, area.y + cross_pos)
            } else {
                (area.x + cross_pos, area.y + main_pos)
            };
            if item.id.as_ref() == id {
                b.x = ix;
                b.y = iy;
                b.w = item.w;
                b.h = item.h;
                b.rotation = 0.;
            }
            solved_items.push((Arc::clone(&item.id), [ix, iy, item.w, item.h]));
        }
    }

    if scratch.solved_pages.len() >= MAX_SOLVED {
        scratch.solved_pages.remove(0);
    }
    scratch.solved_pages.push(SolvedPageEntry {
        parent_id: Arc::clone(parent_shared),
        area_bits,
        pass,
        items: solved_items,
        content,
    });
    Ok(())
}

fn solve_table_entry<'a>(
    ctx: &WorldRef,
    parent_shared: &Arc<str>,
    layout: &str,
    area: Box2,
    scratch: &'a mut LayoutScratch,
) -> Result<&'a SolvedTableEntry, String> {
    let area_bits = area_key_bits(area);
    if let Some(pos) = scratch
        .solved_tables
        .iter()
        .position(|e| e.parent_id.as_ref() == parent_shared.as_ref() && e.area_bits == area_bits)
    {
        return Ok(&scratch.solved_tables[pos]);
    }
    let major_axis = read_enum(ctx, layout, "MajorAxis", 0);
    if major_axis != 0 && major_axis != 1 {
        return Err("invalid UITableLayout.MajorAxis".into());
    }
    let direction = read_enum(ctx, layout, "FillDirection", 1);
    if direction != 0 && direction != 1 {
        return Err("invalid UITableLayout.FillDirection".into());
    }
    let sort = read_enum(ctx, layout, "SortOrder", 0);
    let fill_cols = read_bool(ctx, layout, "FillEmptySpaceColumns", false);
    let fill_rows = read_bool(ctx, layout, "FillEmptySpaceRows", false);
    let h_align = read_enum(ctx, layout, "HorizontalAlignment", 1);
    let v_align = read_enum(ctx, layout, "VerticalAlignment", 1);
    let (pad_x_udim, pad_y_udim) = {
        let world = ctx.borrow();
        read_prop_parsed(&world, layout, "Padding", udim2).unwrap_or(([0., 0.], [0., 0.]))
    };
    let pad_x = pad_x_udim[0] * area.w + pad_x_udim[1] * area.scale;
    let pad_y = pad_y_udim[0] * area.h + pad_y_udim[1] * area.scale;

    struct CellSpec {
        id: Arc<str>,
        w: f64,
        h: f64,
        min: [f64; 2],
        max: [f64; 2],
        name: String,
        order: f64,
    }
    struct MajorSpec {
        id: Arc<str>,
        authored_w: f64,
        authored_h: f64,
        name: String,
        order: f64,
        cells: Vec<CellSpec>,
    }

    ensure_modifiers(ctx, parent_shared, parent_shared, scratch);
    let major_range = scratch
        .modifiers
        .get(parent_shared.as_ref())
        .unwrap()
        .gui_children_range;
    let major_ids: Vec<Arc<str>> = (major_range.0..major_range.1)
        .map(|i| Arc::clone(&scratch.gui_children_arena[i as usize]))
        .collect();

    let mut majors = Vec::with_capacity(major_ids.len());
    for major_id in major_ids {
        let major_props = ensure_gui_props(ctx, &major_id, &major_id, scratch);
        if !major_props.visible {
            continue;
        }
        let (msx, msy) = major_props.size.unwrap_or(([0., 0.], [0., 0.]));
        ensure_modifiers(ctx, &major_id, &major_id, scratch);
        let (major_own_scale, cell_range) = {
            let m = scratch.modifiers.get(major_id.as_ref()).unwrap();
            (m.ui_scale, m.gui_children_range)
        };
        if major_own_scale < 0. || !major_own_scale.is_finite() {
            return Err("invalid UIScale".into());
        }
        let major_scale = area.scale * major_own_scale;
        let mc = major_props.size_constraint;
        let authored_w =
            (msx[0] * (if mc == 2 { area.h } else { area.w }) + msx[1] * area.scale).max(0.)
                * major_own_scale;
        let authored_h =
            (msy[0] * (if mc == 1 { area.w } else { area.h }) + msy[1] * area.scale).max(0.)
                * major_own_scale;

        let cell_ids: Vec<Arc<str>> = (cell_range.0..cell_range.1)
            .map(|i| Arc::clone(&scratch.gui_children_arena[i as usize]))
            .collect();
        let mut cells = Vec::with_capacity(cell_ids.len());
        for cell_id in cell_ids {
            let cell_props = ensure_gui_props(ctx, &cell_id, &cell_id, scratch);
            if !cell_props.visible {
                continue;
            }
            let (csx, csy) = cell_props.size.unwrap_or(([0., 0.], [0., 0.]));
            ensure_modifiers(ctx, &cell_id, &cell_id, scratch);
            let (cell_own_scale, cell_sc, cell_aspect) = {
                let cm = scratch.modifiers.get(cell_id.as_ref()).unwrap();
                (cm.ui_scale, cm.size_constraint, cm.aspect_constraint)
            };
            if cell_own_scale < 0. || !cell_own_scale.is_finite() {
                return Err("invalid UIScale".into());
            }
            let cell_scale = major_scale * cell_own_scale;
            let cc = cell_props.size_constraint;
            let mut cw =
                (csx[0] * (if cc == 2 { area.h } else { area.w }) + csx[1] * major_scale).max(0.)
                    * cell_own_scale;
            let mut ch =
                (csy[0] * (if cc == 1 { area.w } else { area.h }) + csy[1] * major_scale).max(0.)
                    * cell_own_scale;
            let mut min = [0., 0.];
            let mut max = [f64::INFINITY; 2];
            if let Some(sc) = cell_sc {
                let (bmin, bmax) = sc.bounds_at_scale(cell_scale);
                min = bmin;
                max = bmax;
                cw = cw.clamp(min[0], max[0]);
                ch = ch.clamp(min[1], max[1]);
            }
            if let Some(aspect) = cell_aspect {
                apply_aspect_ratio_mod(aspect, &mut cw, &mut ch, true)?;
                min = [cw, ch];
                max = [cw, ch];
            }
            let name = if sort == 0 {
                header_name_string(ctx, &cell_id)
            } else {
                String::new()
            };
            cells.push(CellSpec {
                id: cell_id,
                w: cw,
                h: ch,
                min,
                max,
                name,
                order: cell_props.layout_order,
            });
        }
        cells.sort_by(|a, b| match sort {
            0 => a.name.cmp(&b.name),
            2 => a
                .order
                .partial_cmp(&b.order)
                .unwrap_or(std::cmp::Ordering::Equal),
            _ => std::cmp::Ordering::Equal,
        });
        let name = if sort == 0 {
            header_name_string(ctx, &major_id)
        } else {
            String::new()
        };
        majors.push(MajorSpec {
            id: major_id,
            authored_w,
            authored_h,
            name,
            order: major_props.layout_order,
            cells,
        });
    }
    majors.sort_by(|a, b| match sort {
        0 => a.name.cmp(&b.name),
        2 => a
            .order
            .partial_cmp(&b.order)
            .unwrap_or(std::cmp::Ordering::Equal),
        _ => std::cmp::Ordering::Equal,
    });
    if sort == 1 {
        custom_sort(ctx, layout, &mut majors, |major| &major.id);
    }

    let (num_rows, num_cols) = if major_axis == 0 {
        (
            majors.len(),
            majors.iter().map(|m| m.cells.len()).max().unwrap_or(0),
        )
    } else {
        (
            majors.iter().map(|m| m.cells.len()).max().unwrap_or(0),
            majors.len(),
        )
    };

    let mut col_widths = vec![0.0f64; num_cols];
    let mut row_heights = vec![0.0f64; num_rows];
    if major_axis == 0 {
        for (r, row) in majors.iter().enumerate() {
            if row.cells.is_empty() {
                row_heights[r] = row.authored_h;
            }
            for (c, cell) in row.cells.iter().enumerate() {
                col_widths[c] = col_widths[c].max(cell.w);
                row_heights[r] = row_heights[r].max(cell.h);
            }
        }
    } else {
        for (c, col) in majors.iter().enumerate() {
            if col.cells.is_empty() {
                col_widths[c] = col.authored_w;
            }
            for (r, cell) in col.cells.iter().enumerate() {
                col_widths[c] = col_widths[c].max(cell.w);
                row_heights[r] = row_heights[r].max(cell.h);
            }
        }
    }

    let base_w =
        col_widths.iter().sum::<f64>() + pad_x * num_cols.saturating_sub(1) as f64;
    if fill_cols && num_cols > 0 && area.w > base_w {
        let extra = (area.w - base_w) / num_cols as f64;
        for cw in &mut col_widths {
            *cw += extra;
        }
    }
    let base_h =
        row_heights.iter().sum::<f64>() + pad_y * num_rows.saturating_sub(1) as f64;
    if fill_rows && num_rows > 0 && area.h > base_h {
        let extra = (area.h - base_h) / num_rows as f64;
        for rh in &mut row_heights {
            *rh += extra;
        }
    }

    let total_w =
        col_widths.iter().sum::<f64>() + pad_x * num_cols.saturating_sub(1) as f64;
    let total_h =
        row_heights.iter().sum::<f64>() + pad_y * num_rows.saturating_sub(1) as f64;
    let align_offset = |mode: i64, free: f64| match mode {
        0 => free * 0.5,
        2 => free,
        _ => 0.0,
    };
    let start_x = area.x + align_offset(h_align, area.w - total_w);
    let start_y = area.y + align_offset(v_align, area.h - total_h);

    let mut col_x = Vec::with_capacity(num_cols);
    let mut cx = start_x;
    for &cw in &col_widths {
        col_x.push(cx);
        cx += cw + pad_x;
    }
    let mut row_y = Vec::with_capacity(num_rows);
    let mut ry = start_y;
    for &rh in &row_heights {
        row_y.push(ry);
        ry += rh + pad_y;
    }

    let mut major_items = Vec::with_capacity(majors.len());
    let mut cell_items = Vec::new();
    if major_axis == 0 {
        for (r, row) in majors.iter().enumerate() {
            major_items.push((
                Arc::clone(&row.id),
                [start_x, row_y[r], total_w, row_heights[r]],
            ));
            for (c, cell) in row.cells.iter().enumerate() {
                let cw = if fill_cols {
                    col_widths[c].clamp(cell.min[0], cell.max[0])
                } else {
                    cell.w
                };
                let ch = if fill_rows {
                    row_heights[r].clamp(cell.min[1], cell.max[1])
                } else {
                    cell.h
                };
                cell_items.push((Arc::clone(&cell.id), [col_x[c], row_y[r], cw, ch]));
            }
        }
    } else {
        for (c, col) in majors.iter().enumerate() {
            major_items.push((
                Arc::clone(&col.id),
                [col_x[c], start_y, col_widths[c], total_h],
            ));
            for (r, cell) in col.cells.iter().enumerate() {
                let cw = if fill_cols {
                    col_widths[c].clamp(cell.min[0], cell.max[0])
                } else {
                    cell.w
                };
                let ch = if fill_rows {
                    row_heights[r].clamp(cell.min[1], cell.max[1])
                } else {
                    cell.h
                };
                cell_items.push((Arc::clone(&cell.id), [col_x[c], row_y[r], cw, ch]));
            }
        }
    }

    if scratch.solved_tables.len() >= MAX_SOLVED {
        scratch.solved_tables.remove(0);
    }
    scratch.solved_tables.push(SolvedTableEntry {
        parent_id: Arc::clone(parent_shared),
        area_bits,
        major_items,
        cell_items,
    });
    Ok(scratch.solved_tables.last().unwrap())
}

fn apply_table_layout(
    ctx: &WorldRef,
    parent_shared: &Arc<str>,
    layout: &str,
    id: &str,
    area: Box2,
    b: &mut Box2,
    scratch: &mut LayoutScratch,
) -> Result<(), String> {
    let solved = solve_table_entry(ctx, parent_shared, layout, area, scratch)?;
    if let Some((_, rect)) = solved
        .major_items
        .iter()
        .find(|(item_id, _)| item_id.as_ref() == id)
    {
        b.x = rect[0];
        b.y = rect[1];
        b.w = rect[2];
        b.h = rect[3];
        b.rotation = 0.;
    }
    Ok(())
}

fn apply_table_cell_layout(
    ctx: &WorldRef,
    table_parent_shared: &Arc<str>,
    layout: &str,
    id: &str,
    area: Box2,
    b: &mut Box2,
    scratch: &mut LayoutScratch,
) -> Result<(), String> {
    let solved = solve_table_entry(ctx, table_parent_shared, layout, area, scratch)?;
    if let Some((_, rect)) = solved
        .cell_items
        .iter()
        .find(|(item_id, _)| item_id.as_ref() == id)
    {
        b.x = rect[0];
        b.y = rect[1];
        b.w = rect[2];
        b.h = rect[3];
        b.rotation = 0.;
    }
    Ok(())
}

pub(super) fn button_active(ctx: &WorldRef, id: &str) -> bool {
    read_bool(ctx, id, "Active", true)
}

pub(super) fn interactable(ctx: &WorldRef, id: &str) -> bool {
    read_bool(ctx, id, "Interactable", true)
}

pub fn is_visible(ctx: &WorldRef, id: &str) -> bool {
    let world = ctx.borrow();
    let local_player_id = world.snapshot.get("local_player").and_then(Json::as_str);
    let mut cur_owned: Option<String> = None;
    let mut seen = 0;
    loop {
        let n = cur_owned.as_deref().unwrap_or(id);
        if seen >= MAX_DEPTH {
            return false;
        }
        seen += 1;
        if !read_prop_parsed(&world, n, "Visible", Json::as_bool).unwrap_or(true)
            || !read_prop_parsed(&world, n, "Enabled", Json::as_bool).unwrap_or(true)
        {
            return false;
        }
        let Some(cls) = world.nodes.class_name(n) else {
            return false;
        };
        if cls == "CoreGui" {
            return true;
        }
        if cls == "PlayerGui" {
            return world.nodes.parent(n).flatten().as_deref() == local_player_id;
        }
        match world.nodes.parent(n).flatten() {
            Some(next) => cur_owned = Some(next),
            None => return false,
        }
    }
}
/// Only descend from the local display roots. GUI templates in storage never
/// participate in hit testing or drawing.
fn display_roots(ctx: &WorldRef) -> Vec<String> {
    let mut roots: Vec<String> = Vec::new();
    if let Some(player) = local_player(ctx) {
        roots.extend(
            world::children(ctx, &player)
                .into_iter()
                .filter(|child| class_is(ctx, child, "PlayerGui")),
        );
    }
    let service = {
        let world = ctx.borrow();
        world
            .services
            .get("CoreGui")
            .filter(|core| world.nodes.class_name(core) == Some("CoreGui") && world.nodes.is_live(core))
            .cloned()
    };
    // A world may carry its CoreGui without a service entry.
    // Most snapshots without a registered CoreGui don't contain one at
    // all. The live class index can answer absence without an order walk.
    if let Some(core) = service.or_else(|| {
        let w = ctx.borrow();
        if w.nodes.class_count(&["CoreGui"]) == 0 {
            return None;
        }
        let mut ids = w.header_order();
        ids.find(|id| w.nodes.class_name(id) == Some("CoreGui") && w.nodes.is_live(id))
            .map(str::to_owned)
    }) {
        roots.push(core);
    }
    roots
}

pub fn layout_bounds(ctx: &WorldRef, id: &str) -> Result<[f64; 5], String> {
    layout_bounds_scaled(ctx, id).map(|(bounds, _)| bounds)
}

pub(super) fn layout_bounds_scaled(ctx: &WorldRef, id: &str) -> Result<([f64; 5], f64), String> {
    if !fast_is_gui_object(ctx, id) {
        return Err("target is not a GuiObject".into());
    }
    let disp = DisplayInfo::from_world(&ctx.borrow());
    let b = with_layout_scratch(|scratch| box_for_scratch(ctx, id, disp, scratch, None, 0))?;
    if !b.attached {
        return Err("GUI target is not attached to the local display".into());
    }
    let b = b.screen();
    Ok(([b.x, b.y, b.w, b.h, b.rotation], b.scale))
}
/// Apply physical pixel deltas to a local ScrollingFrame and return the
/// portion consumed after axis and canvas-bound clamping.
pub fn scroll_by(ctx: &WorldRef, id: &str, delta: [f64; 2]) -> Result<[f64; 2], String> {
    scroll_delta(ctx, id, delta, true)
}
/// The furthest a ScrollingFrame scrolls along an axis: its canvas less its
/// window, both as a client keeps them, in single precision. A canvas of
/// 256.04 in a 166 tall frame stops at 90.0400085 (real 0.751 client, 24 Dec
/// 2026, probe gui14).
fn furthest_scroll(canvas: f64, window: f64, scale: f64) -> f64 {
    let left = f64::from(canvas as f32) - f64::from(window as f32);
    if !left.is_finite() {
        return (canvas - window).max(0.) / scale;
    }
    (f64::from(left as f32) / scale).max(0.)
}

fn scroll_delta(ctx: &WorldRef, id: &str, delta: [f64; 2], apply: bool) -> Result<[f64; 2], String> {
    if !class_is(ctx, id, "ScrollingFrame") {
        return Err("scroll target must be a ScrollingFrame".into());
    }
    if delta.iter().any(|v| !v.is_finite() || v.abs() > 4096.) {
        return Err("scroll delta must be finite and bounded".into());
    }
    if !read_bool(ctx, id, "ScrollingEnabled", true) {
        return Ok([0., 0.]);
    }
    let disp = DisplayInfo::from_world(&ctx.borrow());
    let (outer, canvas) = with_layout_scratch(|scratch| -> Result<(Box2, [f64; 2]), String> {
        let outer = box_for_scratch(ctx, id, disp, scratch, None, 0)?;
        if !outer.attached || outer.scale <= 0. {
            return Ok((outer, [0., 0.]));
        }
        let shared = shared_id_for(ctx, id);
        let canvas = scroll_canvas_extent_scratch(ctx, id, &shared, outer, scratch);
        Ok((outer, canvas))
    })?;
    if !outer.attached || outer.scale <= 0. {
        return Ok([0., 0.]);
    }
    let (enabled_x, enabled_y) = {
        let world = ctx.borrow();
        read_prop_parsed(&world, id, "ScrollingDirection", |v| Some(scrolling_axes(v)))
            .unwrap_or((true, true))
    };
    let bar = read_f64(ctx, id, "ScrollBarThickness", 12.).max(0.) * outer.scale;
    let mut window = [outer.w, outer.h];
    let (mut hbar, mut vbar) = (false, false);
    for _ in 0..4 {
        window = [
            (outer.w - if vbar { bar } else { 0. }).max(0.),
            (outer.h - if hbar { bar } else { 0. }).max(0.),
        ];
        let next_h = enabled_x && canvas[0] > window[0];
        let next_v = enabled_y && canvas[1] > window[1];
        if next_h == hbar && next_v == vbar {
            break;
        }
        hbar = next_h;
        vbar = next_v;
    }
    let can_x = enabled_x && canvas[0] > window[0];
    let can_y = enabled_y && canvas[1] > window[1];
    let before = read_vec2(ctx, id, "CanvasPosition").unwrap_or([0.; 2]);
    let after = [
        if can_x {
            (before[0] + delta[0] / outer.scale).clamp(0., furthest_scroll(canvas[0], window[0], outer.scale))
        } else {
            0.
        },
        if can_y {
            (before[1] + delta[1] / outer.scale).clamp(0., furthest_scroll(canvas[1], window[1], outer.scale))
        } else {
            0.
        },
    ];
    let consumed = [
        (after[0] - before[0]) * outer.scale,
        (after[1] - before[1]) * outer.scale,
    ];
    if apply && after != before {
        let mut world = ctx.borrow_mut();
        let data = world.nodes.data_mut(id).ok_or("scroll target disappeared")?;
        data.local_overrides
            .insert("CanvasPosition".into(), json!({"$vector2":after}));
    }
    Ok(consumed)
}

#[path = "gui_navigation.rs"]
mod navigation;
pub(super) use navigation::{forget_selection, install_selection, navigate_gamepad};

struct GuiSelectionState {
    auto_select_gui_enabled: bool,
    navigation_enabled: bool,
    selected_object: Option<String>,
    groups: Vec<(String, navigation::Group)>,
    confirm: Option<(u8, String)>,
}

impl Default for GuiSelectionState {
    fn default() -> Self {
        Self {
            auto_select_gui_enabled: true,
            navigation_enabled: true,
            selected_object: None,
            groups: Vec::new(),
            confirm: None,
        }
    }
}

type GuiSelectionStates =
    Rc<RefCell<HashMap<usize, (Weak<RefCell<world::World>>, GuiSelectionState)>>>;

fn with_gui_selection_state<R>(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    f: impl FnOnce(&mut GuiSelectionState) -> R,
) -> R {
    if lua.app_data_ref::<GuiSelectionStates>().is_none() {
        lua.set_app_data(GuiSelectionStates::default());
    }
    let states = lua
        .app_data_ref::<GuiSelectionStates>()
        .expect("GuiSelectionState installed")
        .clone();
    let mut states = states.borrow_mut();
    states.retain(|_, (world, _)| world.strong_count() > 0);
    let key = Rc::as_ptr(ctx) as usize;
    let weak = Rc::downgrade(ctx);
    let replace = states
        .get(&key)
        .is_some_and(|(stored, _)| !Weak::ptr_eq(stored, &weak));
    if replace {
        states.remove(&key);
    }
    let (_, state) = states
        .entry(key)
        .or_insert_with(|| (weak, GuiSelectionState::default()));
    f(state)
}

fn gui_service_is_live(ctx: &WorldRef, id: &str) -> bool {
    let world = ctx.borrow();
    world.nodes.class_name(id) == Some("GuiService") && world.nodes.is_live(id)
}

fn get_gui_service_auto_select(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
) -> mlua::Result<Option<mlua::Value>> {
    if !gui_service_is_live(ctx, id) {
        return Ok(None);
    }
    Ok(Some(mlua::Value::Boolean(with_gui_selection_state(
        lua,
        ctx,
        |state| state.auto_select_gui_enabled,
    ))))
}

fn set_gui_service_auto_select(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    value: mlua::Value,
) -> mlua::Result<bool> {
    if !class_is(ctx, id, "GuiService") {
        return Ok(false);
    }
    let mlua::Value::Boolean(enabled) = value else {
        return Err(err("AutoSelectGuiEnabled must be a boolean"));
    };
    let changed = with_gui_selection_state(lua, ctx, |state| {
        let changed = state.auto_select_gui_enabled != enabled;
        state.auto_select_gui_enabled = enabled;
        changed
    });
    if changed && lua.app_data_ref::<super::signals::SignalHubRef>().is_some() {
        world::emit_property_changed_direct(lua, ctx, id, "AutoSelectGuiEnabled")?;
    }
    Ok(true)
}

fn get_gui_service_selected_object(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
) -> mlua::Result<Option<mlua::Value>> {
    if !gui_service_is_live(ctx, id) {
        return Ok(None);
    }
    let selected = with_gui_selection_state(lua, ctx, |state| state.selected_object.clone());
    if let Some(sel_id) = selected {
        if ctx.borrow().nodes.is_live(&sel_id) {
            return world::instance(lua, ctx, &sel_id).map(Some);
        }
        with_gui_selection_state(lua, ctx, |state| {
            state.selected_object = None;
        });
    }
    Ok(Some(mlua::Value::Nil))
}

/// Whether a live instance sits under a PlayerGui, StarterGui or CoreGui.
fn under_player_gui(ctx: &WorldRef, id: &str) -> bool {
    let mut cursor = ctx.borrow().nodes.live_parent(id);
    for _ in 0..100_000 {
        let Some(node) = cursor else { return false };
        if world::is_a(ctx, &node, "BasePlayerGui") {
            return true;
        }
        cursor = ctx.borrow().nodes.live_parent(&node);
    }
    false
}

fn set_gui_service_selected_object(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    value: mlua::Value,
) -> mlua::Result<bool> {
    if !class_is(ctx, id, "GuiService") {
        return Ok(false);
    }
    let next = match &value {
        mlua::Value::Nil => None,
        other => {
            let Some(target_id) = world::instance_id(other) else {
                return Err(err("SelectedObject must be a GuiObject or nil"));
            };
            if !world::instance_belongs_to(other, ctx)
                || !ctx.borrow().nodes.contains_key(&target_id)
            {
                return Err(err("SelectedObject belongs to a different world"));
            }
            if !world::is_a(ctx, &target_id, "GuiObject") {
                return Err(err("SelectedObject must be a GuiObject or nil"));
            }
            // Only a GuiObject under a player GUI can be selected; a
            // destroyed one, one under a parentless ScreenGui and one in
            // ReplicatedStorage are refused by full name (real 0.751 client,
            // 24 Dec 2026).
            if !under_player_gui(ctx, &target_id) {
                let name = world::instance_full_name(&ctx.borrow(), &target_id)?;
                return Err(err(format!(
                    "Cannot set GuiService.SelectedObject to {name} because it is not a descendant of a PlayerGui"
                )));
            }
            Some(target_id)
        }
    };
    let (previous, changed) = with_gui_selection_state(lua, ctx, |state| {
        let prev = state
            .selected_object
            .take()
            .filter(|old_id| ctx.borrow().nodes.is_live(old_id));
        let changed = prev != next;
        if changed {
            state.confirm = None;
        }
        state.selected_object = next.clone();
        (prev, changed)
    });
    if changed && lua.app_data_ref::<super::signals::SignalHubRef>().is_some() {
        world::emit_property_changed_direct(lua, ctx, id, "SelectedObject")?;
        if let Some(old_id) = previous {
            if ctx.borrow().nodes.is_live(&old_id) {
                super::signals::fire(lua, ctx, &old_id, "SelectionLost", mlua::MultiValue::new())?;
            }
        }
        if let Some(ref new_id) = next {
            if ctx.borrow().nodes.is_live(new_id) {
                super::signals::fire(
                    lua,
                    ctx,
                    new_id,
                    "SelectionGained",
                    mlua::MultiValue::new(),
                )?;
            }
        }
    }
    Ok(true)
}

/// Client-only GuiService properties that replication never carries.
fn gui_service_property(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
) -> mlua::Result<Option<mlua::Value>> {
    if !class_is(ctx, id, "GuiService") {
        return Ok(None);
    }
    let value = match key {
        // The area right of the menu buttons, as tall as the topbar inset
        // (TopbarPlus and PlayerModule read its Height to pick a layout).
        "TopbarInset" => {
            let display = DisplayInfo::from_world(&ctx.borrow());
            let width = display.size.map_or(0., |s| s[0]);
            let height = display.core_insets[1];
            let left = if height > 0. { display.topbar_left.min(width) } else { 0. };
            json!({"$rect":[{"$vector2":[left,0]},{"$vector2":[width,height]}]})
        }
        "ViewportSizeInMM" => json!({"$vector2":[0,0]}),
        "PreferredTextSize" => json!({"$enum":{"type":"PreferredTextSize","name":"Medium","value":1}}),
        "DisplayScalingMode" => {
            json!({"$enum":{"type":"DisplayScalingMode","name":"Default","value":0}})
        }
        "ViewportDisplaySize" => {
            json!({"$enum":{"type":"DisplaySize","name":"Medium","value":1}})
        }
        "PreferredTransparency" => json!(0),
        "MenuIsOpen" | "IsModalDialog" | "IsWindows" => Json::Bool(false),
        // True on a real 0.751 desktop client too (read on a Mac, 23 Dec 2026), until a
        // script sets it: `GuiService.TouchControlsEnabled = false` reads false there.
        "TouchControlsEnabled" => super::world::get_property(ctx, id, key)
            .ok()
            .filter(Json::is_boolean)
            .unwrap_or(Json::Bool(true)),
        "ReducedMotionEnabled" => Json::Bool(false),
        "SelectedCoreObject" => Json::Null,
        _ => return Ok(None),
    };
    super::values::from_json(lua, &value).map(Some)
}

fn clips_rotated_children(ctx: &WorldRef) -> bool {
    let world = ctx.borrow();
    let Some(starter) = world.services.get("StarterGui") else {
        return true;
    };
    // Current rollout defaults to enabled. Older snapshots used a boolean.
    read_prop_parsed(&world, starter, "ClipsDescendantsSupportsRotation", |v| {
        v.as_bool().or_else(|| enum_value(v).map(|state| state != 1))
    })
    .unwrap_or(true)
}

#[derive(Clone, Default)]
struct GuiClip {
    rect: Option<[f64; 4]>,
    // CanvasGroup masks survive even when ordinary rotational clipping is off.
    group: Option<Rc<[[f64; 2]]>>,
}

fn intersect_clip(clip: Option<[f64; 4]>, b: Box2) -> Option<[f64; 4]> {
    // Ordinary rotated frames are not rectangular clipping masks.
    if b.rotation != 0. {
        return clip;
    }
    let rect = [b.x, b.y, b.x + b.w, b.y + b.h];
    Some(match clip {
        Some(old) => [
            old[0].max(rect[0]),
            old[1].max(rect[1]),
            old[2].min(rect[2]),
            old[3].min(rect[3]),
        ],
        None => rect,
    })
}

/// Intersect two clockwise screen-space masks. Ordinary scroll panels stay
/// on the rectangle fast path; a rotated CanvasGroup needs a polygon.
fn mask_polygon(b: Box2, outer: Option<&[[f64; 2]]>) -> Rc<[[f64; 2]]> {
    if b.w <= 0. || b.h <= 0. {
        return Rc::from([]);
    }
    let (s, c) = b.sin_cos();
    let (w, h) = (b.w * 0.5, b.h * 0.5);
    let corners = [[-w, -h], [w, -h], [w, h], [-w, h]].map(|[x, y]| {
        [b.x + w + c * x - s * y, b.y + h + s * x + c * y]
    });
    let Some(outer) = outer else {
        return Rc::from(corners);
    };
    let mut polygon = outer.to_vec();
    let mut clipped = Vec::with_capacity(outer.len() + 4);
    for (i, [ax, ay]) in corners.into_iter().enumerate() {
        let [bx, by] = corners[(i + 1) % 4];
        let side = |[x, y]: [f64; 2]| (bx - ax) * (y - ay) - (by - ay) * (x - ax);
        let Some(mut prev) = polygon.last().copied() else {
            break;
        };
        let mut d = side(prev);
        for &p in &polygon {
            let next = side(p);
            if (d < 0. && next > 0.) || (d > 0. && next < 0.) {
                let t = d / (d - next);
                clipped.push([
                    prev[0] + t * (p[0] - prev[0]),
                    prev[1] + t * (p[1] - prev[1]),
                ]);
            }
            if next >= 0. {
                clipped.push(p);
            }
            prev = p;
            d = next;
        }
        std::mem::swap(&mut polygon, &mut clipped);
        clipped.clear();
    }
    Rc::from(polygon)
}

fn box_contains_point(b: Box2, px: f64, py: f64) -> bool {
    if !b.attached || b.w <= 0. || b.h <= 0. {
        return false;
    }
    if b.rotation == 0. {
        return px >= b.x && px <= b.x + b.w && py >= b.y && py <= b.y + b.h;
    }
    let cx = b.x + b.w * 0.5;
    let cy = b.y + b.h * 0.5;
    let dx = px - cx;
    let dy = py - cy;
    let (sin_t, cos_t) = b.sin_cos();
    let lx = dx * cos_t + dy * sin_t;
    let ly = -dx * sin_t + dy * cos_t;
    lx.abs() <= b.w * 0.5 + 1e-9 && ly.abs() <= b.h * 0.5 + 1e-9
}

// Reject only boxes entirely outside their mask, before they consume a
// preview slot. Still visit their children: an overflowing child can be
// inside the mask even if its parent is not.
fn overlaps_clip(b: Box2, clip: Option<[f64; 4]>) -> bool {
    let Some([l, t, r, bottom]) = clip else { return true };
    if r <= l || bottom <= t {
        return false;
    }
    if b.rotation == 0. {
        return b.x < r && b.y < bottom && b.x + b.w > l && b.y + b.h > t;
    }
    // Separating axes of a screen rectangle and a rotated rectangle.
    let (s, c) = b.sin_cos();
    let (w, h) = (r - l, bottom - t);
    let dx = 2. * b.x + b.w - l - r;
    let dy = 2. * b.y + b.h - t - bottom;
    dx.abs() < w + b.w * c.abs() + b.h * s.abs()
        && dy.abs() < h + b.w * s.abs() + b.h * c.abs()
        && (dx * c + dy * s).abs() < b.w + w * c.abs() + h * s.abs()
        && (dy * c - dx * s).abs() < b.h + w * s.abs() + h * c.abs()
}

#[allow(clippy::too_many_arguments)]
fn collect_gui_hits(
    ctx: &WorldRef,
    parent_shared: &Arc<str>,
    pass: GuiPass,
    scratch: &mut LayoutScratch,
    layer: ScreenLayer,
    clip: &GuiClip,
    scroll: Option<&Arc<str>>,
    depth: usize,
) {
    if depth >= MAX_DEPTH {
        return;
    }
    let clipped = clip.rect.zip(pass.point).is_some_and(|([l, t, r, bottom], [px, py])| {
        r <= l || bottom <= t || px < l || px > r || py < t || py > bottom
    });
    if clipped && pass.clip_rotated {
        return;
    }
    ensure_modifiers(ctx, parent_shared, parent_shared, scratch);
    let range = scratch
        .modifiers
        .get(parent_shared.as_ref())
        .unwrap()
        .gui_children_range;
    let first = scratch.paint_slots.len();
    let sort_siblings = layer.z_behavior == 1 && range.1 - range.0 > 1;
    if sort_siblings {
        for idx in range.0..range.1 {
            let child = Arc::clone(&scratch.gui_children_arena[idx as usize]);
            let z = ensure_gui_props(ctx, &child, &child, scratch).z_index;
            scratch.paint_slots.push((z, idx));
        }
        scratch.paint_slots[first..].sort_unstable();
    }
    for idx in range.0..range.1 {
        let arena_idx = if sort_siblings {
            scratch.paint_slots[first + (idx - range.0) as usize].1
        } else {
            idx
        };
        let child = Arc::clone(&scratch.gui_children_arena[arena_idx as usize]);
        let props = ensure_gui_props(ctx, &child, &child, scratch);
        if !props.visible {
            continue;
        }
        let Ok(b) = box_for_scratch(ctx, &child, pass.display, scratch, None, 0) else {
            scratch.skipped_gui += 1;
            continue;
        };
        if !b.attached {
            continue;
        }
        let b = b.screen();
        let clips = pass.clip_rotated || b.rotation == 0.;
        let rect = if clips { clip.rect } else { None };
        let scroll = if pass.point.is_none()
            && class_is(ctx, &child, "ScrollingFrame")
            && read_bool(ctx, &child, "ScrollingEnabled", true)
        {
            Some(&child)
        } else {
            scroll
        };
        let include = match pass.point {
            Some([x, y]) => (!clipped || !clips) && box_contains_point(b, x, y),
            None => b.w > 0. && b.h > 0. && overlaps_clip(b, rect),
        };
        if include {
            scratch.hits.push(GuiHit {
                display_order: layer.display_order,
                global_z: props.z_index,
                clip: GuiClip {
                    rect,
                    group: clip.group.clone(),
                },
                scroll: scroll.cloned(),
                id: Arc::clone(&child),
            });
        }
        let mut next_clip = clip.clone();
        let mut descend = true;
        if class_is(ctx, &child, "CanvasGroup") {
            if let Some([x, y]) = pass.point {
                descend = box_contains_point(b, x, y);
            } else if pass.clip_rotated && b.rotation == 0. {
                next_clip.rect = intersect_clip(clip.rect, b);
            } else {
                next_clip.group = Some(mask_polygon(b, clip.group.as_deref()));
            }
        } else if props.clips_descendants {
            next_clip.rect = intersect_clip(clip.rect, b);
        }
        if descend {
            collect_gui_hits(ctx, &child, pass, scratch, layer, &next_clip, scroll, depth + 1);
        }
    }
    scratch.paint_slots.truncate(first);
}

/// Back-to-front per screen. Sibling layers use ordered depth-first traversal;
/// Global layers apply a stable Z sort so ties retain traversal order.
fn collect_layers(
    ctx: &WorldRef,
    roots: &[String],
    display: DisplayInfo,
    point: Option<[f64; 2]>,
    scratch: &mut LayoutScratch,
) {
    let pass = GuiPass {
        display,
        point,
        clip_rotated: clips_rotated_children(ctx),
    };
    let mut stack: Vec<_> = roots
        .iter()
        .rev()
        .filter(|root| read_bool(ctx, root, "Enabled", true) && read_bool(ctx, root, "Visible", true))
        .flat_map(|root| ctx.borrow().live_children(root).into_iter().rev())
        .map(|child| (child, 2))
        .collect();
    let mut screens = Vec::new();
    while let Some((screen, depth)) = stack.pop() {
        if depth >= MAX_DEPTH {
            continue;
        }
        if class_is(ctx, &screen, "Folder") {
            let children = ctx.borrow().live_children(&screen);
            stack.extend(children.into_iter().rev().map(|child| (child, depth + 1)));
            continue;
        }
        if !class_is(ctx, &screen, "ScreenGui") || !read_bool(ctx, &screen, "Enabled", true) {
            continue;
        }
        // The client's own dialog layer is not part of this display (see the field).
        if ctx.borrow().engine_dialog_layer.as_deref() == Some(screen.as_str()) {
            continue;
        }
        if !box_for_scratch(ctx, &screen, display, scratch, None, 0).is_ok_and(|b| b.attached) {
            continue;
        }
        let layer = ScreenLayer {
            display_order: read_f64(ctx, &screen, "DisplayOrder", 0.).floor() as i64,
            screen_order: screens.len(),
            z_behavior: read_enum(ctx, &screen, "ZIndexBehavior", 0),
        };
        screens.push((layer, shared_id_for(ctx, &screen), depth));
    }
    screens.sort_unstable_by_key(|(layer, _, _)| (layer.display_order, layer.screen_order));
    for (layer, shared, depth) in screens {
        let first = scratch.hits.len();
        collect_gui_hits(ctx, &shared, pass, scratch, layer, &GuiClip::default(), None, depth);
        if layer.z_behavior != 1 {
            scratch.hits[first..].sort_by_key(|hit| hit.global_z);
        }
    }
}

/// GuiService:Select searches descendants only, using the same visibility,
/// clipping, rotation, scrolling and inset calculations as the rendered GUI.
fn gui_service_select(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    args: mlua::MultiValue,
) -> mlua::Result<mlua::MultiValue> {
    // Roblox's message for a selection parent away from the player's GUI,
    // destroyed ones and non-GUI instances included (real 0.751 client,
    // 24 Dec 2026).
    const NOT_UNDER_GUI: &str =
        "Calling GuiService:Select() on an instance that is not a descendant of a BasePlayerGui";
    let value = args.front().filter(|value| !matches!(value, mlua::Value::Nil))
        .ok_or_else(|| err("GuiService:Select() called with a nil value"))?;
    let parent = Some(value)
        .filter(|value| world::instance_belongs_to(value, ctx))
        .and_then(world::instance_id)
        .ok_or_else(|| err("Select expects a selection parent"))?;
    let live = ctx.borrow().nodes.is_live(&parent);
    if !live || !(world::is_a(ctx, &parent, "BasePlayerGui") || under_player_gui(ctx, &parent)) {
        return Err(err(NOT_UNDER_GUI));
    }
    // Under another player GUI, such as StarterGui, nothing is shown, so
    // nothing is selected (real 0.751 client, 24 Dec 2026).
    let Some(root) = local_player(ctx)
        .and_then(|player| {
            world::children(ctx, &player).into_iter().find(|gui| {
                class_is(ctx, gui, "PlayerGui") && is_descendant(ctx, &parent, gui)
            })
        })
    else {
        return Ok(mlua::MultiValue::new());
    };
    let display = DisplayInfo::from_world(&ctx.borrow());
    let viewport = display.inset_area(0).map_err(err)?;
    let selected = with_layout_scratch(|scratch| {
        collect_layers(ctx, &[root], display, None, scratch);
        let mut best = None;
        let mut order = f64::INFINITY;
        for hit in &scratch.hits {
            let child = hit.id.as_ref();
            if child == parent || !is_descendant(ctx, child, &parent) {
                continue;
            }
            let rank = read_f64(ctx, child, "SelectionOrder", 0.);
            if rank >= order || !navigation::selectable(ctx, hit, scratch.boxes[child].screen(), viewport) {
                continue;
            }
            order = rank;
            best = Some(hit.id.clone());
        }
        best
    });
    if let Some(selected) = selected {
        set_gui_service_selected_object(lua, ctx, id, world::instance(lua, ctx, &selected)?)?;
    }
    Ok(mlua::MultiValue::new())
}

/// Mouse input at a screen point (input_screen.rs): the GUI objects at a point
/// of the GuiObject space (AbsolutePosition, InputObject.Position), topmost
/// first, by GetGuiObjectsAtPosition's rules over the local PlayerGui and CoreGui.
pub(super) fn objects_at_point(ctx: &WorldRef, point: [f64; 2]) -> Vec<String> {
    let roots = display_roots(ctx);
    if roots.is_empty() {
        return Vec::new();
    }
    let display = DisplayInfo::from_world(&ctx.borrow());
    with_layout_scratch(|scratch| {
        collect_layers(ctx, &roots, display, Some(point), scratch);
        scratch.hits.iter().rev().map(|hit| hit.id.to_string()).collect()
    })
}

/// GuiService:GetGuiInset()'s top left (what UserInputService:GetMouseLocation
/// adds to the GuiObject space) and the display size, for input_screen.rs.
pub(super) fn screen_metrics(ctx: &WorldRef) -> ([f64; 2], [f64; 2]) {
    let display = DisplayInfo::from_world(&ctx.borrow());
    ([display.core_insets[0], display.core_insets[1]], display.size.unwrap_or([0., 0.]))
}

pub(super) fn touch_hits_gui(ctx:&WorldRef,point:[f64;2])->bool {
    let roots=display_roots(ctx);
    if roots.is_empty() {return false;}
    let display=DisplayInfo::from_world(&ctx.borrow());
    with_layout_scratch(|scratch|{
        collect_layers(ctx,&roots,display,Some(point),scratch);
        !scratch.hits.is_empty()
    })
}

/// Overlapping GUI objects at a screen point, topmost first (by display order,
/// ZIndexBehavior, and creation/layout order).
fn gui_objects_at_position(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    args: mlua::MultiValue,
) -> mlua::Result<mlua::MultiValue> {
    let layer = world::is_a(ctx, id, "LayerCollector");
    if !layer && !class_is(ctx, id, "CoreGui") && !world::is_a(ctx, id, "BasePlayerGui") {
        return Err(err("GetGuiObjectsAtPosition requires a GUI root"));
    }
    let mut iter = args.into_iter();
    let (Some(arg0), Some(arg1), None) = (iter.next(), iter.next(), iter.next()) else {
        return Err(err("GetGuiObjectsAtPosition expects x and y"));
    };
    let coord = |v: &mlua::Value| -> mlua::Result<f64> {
        let n = match v {
            mlua::Value::Integer(n) => *n as f64,
            mlua::Value::Number(n) => *n,
            _ => return Err(err("GUI position must be a number")),
        };
        if !n.is_finite() {
            return Err(err("GUI position must be finite"));
        }
        Ok(n)
    };
    let px = coord(&arg0)?;
    let py = coord(&arg1)?;
    let disp = DisplayInfo::from_world(&ctx.borrow());
    let array = with_layout_scratch(|scratch| -> mlua::Result<mlua::Table> {
        if layer {
            if read_bool(ctx,id,"Enabled",true) {
                let pass = GuiPass { display: disp, point: Some([px,py]), clip_rotated: clips_rotated_children(ctx) };
                let screen = ScreenLayer { display_order: 0, screen_order: 0, z_behavior: read_enum(ctx,id,"ZIndexBehavior",0) };
                collect_gui_hits(ctx, &shared_id_for(ctx,id), pass, scratch, screen, &GuiClip::default(), None, 1);
                if screen.z_behavior != 1 {
                    scratch.hits.sort_by_key(|hit| hit.global_z);
                }
            }
        } else {
            collect_layers(ctx, &[id.to_owned()], disp, Some([px, py]), scratch);
        }
        // MAX_GUI is a transport limit, not a limit on the game's query.
        let array = lua.create_table_with_capacity(scratch.hits.len(), 0)?;
        for (index, hit) in scratch.hits.iter().rev().enumerate() {
            array.raw_set(index + 1, world::instance(lua, ctx, &hit.id)?)?;
        }
        Ok(array)
    })?;
    let mut out = mlua::MultiValue::new();
    out.push_back(mlua::Value::Table(array));
    Ok(out)
}

/// UIDragDetector reports local Position/Rotation, not absolute screen
/// geometry. Resolve on each read so changes and reparenting take effect.
fn ui_drag_reference(ctx: &WorldRef, id: &str) -> Option<String> {
    let gui = |node: &String| ctx.borrow().nodes.is_live(node) && world::is_a(ctx, node, "GuiObject");
    let reference = world::ref_id(&prop(ctx, id, "ReferenceUIInstance", Json::Null));
    if let Some(node) = reference.filter(gui) {
        return Some(node);
    }
    let item = ctx.borrow().nodes.parent(id).flatten().filter(gui)?;
    let parent = ctx.borrow().nodes.parent(&item).flatten().filter(gui);
    parent.or(Some(item))
}

fn gui_service_noop(
    _lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    _args: mlua::MultiValue,
) -> mlua::Result<mlua::MultiValue> {
    if class(ctx, id) != "GuiService" {
        return Err(err("GuiService receiver required"));
    }
    Ok(mlua::MultiValue::new())
}

fn is_ten_foot_interface(
    _lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    _args: mlua::MultiValue,
) -> mlua::Result<mlua::MultiValue> {
    if class(ctx, id) != "GuiService" {
        return Err(err("IsTenFootInterface requires GuiService"));
    }
    // This host implements the desktop UI, not Roblox's console UI. This is
    // independent of a connected gamepad or the viewport dimensions.
    Ok(mlua::MultiValue::from_vec(vec![mlua::Value::Boolean(false)]))
}

/// Roblox's current topbar, as a real 0.751 desktop client lays it out (read
/// 23 Dec 2026): 58 px tall. GuiService.TopbarInset starts right of the menu
/// button, 120 px in, and 44 px further while the Chat CoreGui is enabled
/// (the chat icon): Work at a Pizza Place, which turns Chat off, reads 120;
/// Brookhaven, and Pizza with Chat turned back on, read 164. No other
/// CoreGuiType moves it, and SetCore("TopbarEnabled", false) changes neither
/// it nor GetGuiInset.
const HEADLESS_CORE_INSETS: [f64; 4] = [0., 58., 0., 0.];
const TOPBAR_MENU_WIDTH: f64 = 120.;
const TOPBAR_CHAT_ICON_WIDTH: f64 = 44.;
fn topbar_left(world: &world::World) -> f64 {
    TOPBAR_MENU_WIDTH + if world.topbar_chat_icon { TOPBAR_CHAT_ICON_WIDTH } else { 0. }
}

/// The topbar shows its chat icon while the Chat CoreGui is enabled
/// (StarterGui:SetCoreGuiEnabled): GuiService.TopbarInset moves with it, and
/// so do layouts under TopbarSafeInsets.
pub(super) fn set_topbar_chat_icon(lua: &mlua::Lua, ctx: &WorldRef, shown: bool) -> mlua::Result<()> {
    let gui_service = {
        let mut world = ctx.borrow_mut();
        if world.topbar_chat_icon == shown {
            return Ok(());
        }
        world.topbar_chat_icon = shown;
        world.services.get("GuiService").cloned()
    };
    forget_kept_layout();
    if let Some(id) = gui_service {
        world::emit_property_changed_direct(lua, ctx, &id, "TopbarInset")?;
    }
    Ok(())
}

fn get_inset_area(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    _id: &str,
    args: mlua::MultiValue,
) -> mlua::Result<mlua::MultiValue> {
    let mode = super::enums::cast_enum_arg(lua, "ScreenInsets", args.front(), 1)?;
    let display = DisplayInfo::from_world(&ctx.borrow());
    let [x, y, w, h] = display.inset_area(i64::from(mode)).map_err(mlua::Error::RuntimeError)?;
    let rect = json!({"$rect":[{"$vector2":[x,y]},{"$vector2":[x+w,y+h]}]});
    Ok(mlua::MultiValue::from_vec(vec![super::values::from_json(lua, &rect)?]))
}

fn get_gui_inset(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    _args: mlua::MultiValue,
) -> mlua::Result<mlua::MultiValue> {
    if !class_is(ctx, id, "GuiService") {
        return Err(err("GetGuiInset requires GuiService"));
    }
    let insets = DisplayInfo::from_world(&ctx.borrow()).core_insets;
    Ok(mlua::MultiValue::from_vec(vec![
        super::values::from_json(lua, &json!({"$vector2":[insets[0],insets[1]]}))?,
        super::values::from_json(lua, &json!({"$vector2":[insets[2],insets[3]]}))?,
    ]))
}

fn get_screen_resolution(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    _args: mlua::MultiValue,
) -> mlua::Result<mlua::MultiValue> {
    if !class_is(ctx, id, "GuiService") {
        return Err(err("GetScreenResolution requires GuiService"));
    }
    let size = {
        let world = ctx.borrow();
        world
            .snapshot
            .get("display")
            .and_then(|d| DisplayInfo::from_json(d).size)
            .filter(|[w, h]| *w > 0. && *h > 0.)
    }
    .or_else(|| {
        let cam_id = super::camera::current_camera(ctx)?;
        if let Some([vw, vh]) = read_vec2(ctx, &cam_id, "ViewportSize") {
            if vw > 1. || vh > 1. {
                return Some([vw, vh]);
            }
        }
        let [vw, vh] = super::camera::viewport_size(ctx, &cam_id);
        (vw > 1. || vh > 1.).then_some([vw, vh])
    })
    .unwrap_or([1920.0, 1080.0]);
    Ok(mlua::MultiValue::from_vec(vec![display_vector(
        lua, size[0], size[1],
    )?]))
}

fn resolve_page_layout_pages(ctx: &WorldRef, layout_id: &str) -> Result<(Vec<String>, Option<usize>), String> {
    let Some(container) = parent(ctx, layout_id) else {
        return Ok((Vec::new(), None));
    };
    let sort = read_enum(ctx, layout_id, "SortOrder", 0);
    let raw_children = ctx.borrow().live_children(&container);
    let mut pages: Vec<(String, String, f64)> = Vec::new();
    for child in raw_children {
        if !fast_is_gui_object(ctx, &child) {
            continue;
        }
        if !read_bool(ctx, &child, "Visible", true) {
            continue;
        }
        let name = if sort == 0 {
            header_name_string(ctx, &child)
        } else {
            String::new()
        };
        let order = if sort == 2 {
            read_f64(ctx, &child, "LayoutOrder", 0.)
        } else {
            0.
        };
        pages.push((child, name, order));
    }
    pages.sort_by(|a, b| match sort {
        0 => a.1.cmp(&b.1),
        2 => a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal),
        _ => std::cmp::Ordering::Equal,
    });
    if sort == 1 {
        custom_sort(ctx, layout_id, &mut pages, |page| &page.0);
    }
    let page_ids: Vec<String> = pages.into_iter().map(|(id, _, _)| id).collect();
    if page_ids.is_empty() {
        return Ok((page_ids, None));
    }
    let active_idx = {
        let world = ctx.borrow();
        if !world.nodes.is_materialized(layout_id) {
            0
        } else {
            let saved_id = read_prop_parsed(&world, layout_id, "__rove_current_page", |v| {
                v.as_str().map(str::to_owned)
            });
            if let Some(ref sid) = saved_id {
                if let Some(pos) = page_ids.iter().position(|p| p == sid) {
                    pos
                } else {
                    let saved_idx = read_prop_parsed(
                        &world,
                        layout_id,
                        "__rove_current_page_index",
                        Json::as_u64,
                    )
                    .unwrap_or(0) as usize;
                    saved_idx.min(page_ids.len() - 1)
                }
            } else {
                0
            }
        }
    };
    Ok((page_ids, Some(active_idx)))
}

fn transition_page_layout(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    layout_id: &str,
    pages: &[String],
    old_idx: usize,
    new_idx: usize,
) -> mlua::Result<()> {
    let Some(new_page_id) = pages.get(new_idx) else {
        return Ok(());
    };
    {
        let mut world = ctx.borrow_mut();
        let data = world
            .nodes
            .data_mut(layout_id)
            .ok_or_else(|| err("UIPageLayout disappeared"))?;
        data.local_overrides
            .insert("__rove_current_page".into(), json!(new_page_id));
        data.local_overrides
            .insert("__rove_current_page_index".into(), json!(new_idx));
    }
    if old_idx != new_idx && lua.app_data_ref::<super::signals::SignalHubRef>().is_some() {
        let old_page_id = &pages[old_idx];
        world::emit_property_changed_direct(lua, ctx, layout_id, "CurrentPage")?;
        let old_inst = world::instance(lua, ctx, old_page_id)?;
        let new_inst = world::instance(lua, ctx, new_page_id)?;
        super::signals::fire(
            lua,
            ctx,
            layout_id,
            "PageLeave",
            mlua::MultiValue::from_vec(vec![old_inst]),
        )?;
        super::signals::fire(
            lua,
            ctx,
            layout_id,
            "PageEnter",
            mlua::MultiValue::from_vec(vec![new_inst.clone()]),
        )?;
        super::signals::fire(
            lua,
            ctx,
            layout_id,
            "Stopped",
            mlua::MultiValue::from_vec(vec![new_inst]),
        )?;
    }
    Ok(())
}

/// Roblox (checked on a server, 7 Dec 2026): destroying a UIPageLayout's
/// current page when it is the only page leaves CurrentPage on the destroyed
/// page (Parent nil) until a page is added; with other pages left it moves to
/// one of them. MM2's EmoteController destroys the template Row1, the only
/// page of "Game Emotes" for an account that owns no game emotes, then reads
/// `CurrentPage.LayoutOrder`: Rove's nil raised "attempt to index nil with
/// 'LayoutOrder'" (EmoteController:198) where Roblox reads 1.
#[derive(Default)]
struct StalePages(std::cell::RefCell<std::collections::HashMap<String, String>>);

/// Destroyed pages a page layout may still report as its CurrentPage; the
/// destroyed-instance sweep keeps their records.
pub(crate) fn stale_page_ids(lua: &mlua::Lua) -> Vec<String> {
    lua.app_data_ref::<StalePages>()
        .map(|stale| stale.0.borrow().values().cloned().collect())
        .unwrap_or_default()
}

/// Before `child` is destroyed: remember it on its container's page layouts
/// when it is their current and only page.
pub(crate) fn note_page_destroying(lua: &mlua::Lua, ctx: &WorldRef, child: &str) {
    let Some(container) = parent(ctx, child) else { return };
    let layouts: Vec<String> = {
        let world = ctx.borrow();
        if world.nodes.class_count(&["UIPageLayout"]) == 0 {
            return;
        }
        world
            .nodes
            .class_ids("UIPageLayout")
            .into_iter()
            .filter(|id| world.nodes.is_live(id) && world.nodes.parent(id).flatten().as_deref() == Some(container.as_str()))
            .collect()
    };
    if layouts.is_empty() {
        return;
    }
    if lua.app_data_ref::<StalePages>().is_none() {
        lua.set_app_data(StalePages::default());
    }
    let Some(stale) = lua.app_data_ref::<StalePages>() else { return };
    let mut stale = stale.0.borrow_mut();
    for layout in layouts {
        let Ok((pages, active)) = resolve_page_layout_pages(ctx, &layout) else { continue };
        if pages.len() == 1 && active == Some(0) && pages[0] == child {
            if stale.len() >= 4096 {
                stale.clear();
            }
            stale.insert(layout, child.to_owned());
        } else {
            stale.remove(&layout);
        }
    }
}

fn page_layout_current_page(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
) -> mlua::Result<Option<mlua::Value>> {
    if !class_is(ctx, id, "UIPageLayout") {
        return Ok(None);
    }
    let (pages, active) = resolve_page_layout_pages(ctx, id).map_err(err)?;
    match active.and_then(|idx| pages.get(idx)) {
        Some(page_id) => world::instance(lua, ctx, page_id).map(Some),
        None => {
            let stale = lua
                .app_data_ref::<StalePages>()
                .and_then(|stale| stale.0.borrow().get(id).cloned())
                .filter(|page| {
                    let world = ctx.borrow();
                    world.nodes.contains_key(page) && !world.nodes.is_live(page)
                });
            match stale {
                Some(page) => world::instance(lua, ctx, &page).map(Some),
                None => Ok(Some(mlua::Value::Nil)),
            }
        }
    }
}

fn readonly_current_page(
    _: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    _: mlua::Value,
) -> mlua::Result<bool> {
    if class_is(ctx, id, "UIPageLayout") {
        return Err(err("CurrentPage is read-only"));
    }
    Ok(false)
}

fn page_layout_next(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    _args: mlua::MultiValue,
) -> mlua::Result<mlua::MultiValue> {
    if !class_is(ctx, id, "UIPageLayout") {
        return Err(err("Next requires UIPageLayout"));
    }
    let (pages, Some(cur)) = resolve_page_layout_pages(ctx, id).map_err(err)? else {
        return Ok(mlua::MultiValue::new());
    };
    let circular = read_bool(ctx, id, "Circular", false);
    let target = if cur + 1 < pages.len() {
        cur + 1
    } else if circular {
        0
    } else {
        cur
    };
    transition_page_layout(lua, ctx, id, &pages, cur, target)?;
    Ok(mlua::MultiValue::new())
}

fn page_layout_previous(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    _args: mlua::MultiValue,
) -> mlua::Result<mlua::MultiValue> {
    if !class_is(ctx, id, "UIPageLayout") {
        return Err(err("Previous requires UIPageLayout"));
    }
    let (pages, Some(cur)) = resolve_page_layout_pages(ctx, id).map_err(err)? else {
        return Ok(mlua::MultiValue::new());
    };
    let circular = read_bool(ctx, id, "Circular", false);
    let target = if cur > 0 {
        cur - 1
    } else if circular {
        pages.len() - 1
    } else {
        0
    };
    transition_page_layout(lua, ctx, id, &pages, cur, target)?;
    Ok(mlua::MultiValue::new())
}

fn page_layout_jump_to(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    args: mlua::MultiValue,
) -> mlua::Result<mlua::MultiValue> {
    if !class_is(ctx, id, "UIPageLayout") {
        return Err(err("JumpTo requires UIPageLayout"));
    }
    let mut iter = args.into_iter();
    let (Some(arg0), None) = (iter.next(), iter.next()) else {
        return Err(err("JumpTo expects a GuiObject Instance"));
    };
    // Roblox's messages (real 0.751 client, 24 Dec 2026): nil, then anything
    // that is no GuiObject (a Folder, a Part), by name.
    if matches!(arg0, mlua::Value::Nil) {
        return Err(err("nil Instance passed to PageLayout JumpTo"));
    }
    let Some(page_id) = world::instance_id(&arg0) else {
        return Err(err("JumpTo expects a GuiObject Instance"));
    };
    if !world::instance_belongs_to(&arg0, ctx) || !ctx.borrow().nodes.contains_key(&page_id) {
        return Err(err("JumpTo expects a GuiObject Instance"));
    }
    if !world::is_a(ctx, &page_id, "GuiObject") {
        let name = header_name_string(ctx, &page_id);
        return Err(err(format!("{name} passed to PageLayout JumpTo is not a GuiObject")));
    }
    // A GuiObject that is not one of the layout's pages is refused by name: a
    // destroyed page, a hidden one, a frame elsewhere, a parentless label
    // (real 0.751 client, 24 Dec 2026).
    let (pages, cur) = resolve_page_layout_pages(ctx, id).map_err(err)?;
    let target = ctx.borrow().nodes.is_live(&page_id)
        .then(|| pages.iter().position(|p| p == &page_id))
        .flatten();
    let Some(target) = target else {
        let name = header_name_string(ctx, &page_id);
        return Err(err(format!("{name} passed to PageLayout JumpTo is not part of the layout")));
    };
    if let Some(cur) = cur {
        transition_page_layout(lua, ctx, id, &pages, cur, target)?;
    }
    Ok(mlua::MultiValue::new())
}

fn page_layout_jump_to_index(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    args: mlua::MultiValue,
) -> mlua::Result<mlua::MultiValue> {
    if !class_is(ctx, id, "UIPageLayout") {
        return Err(err("JumpToIndex requires UIPageLayout"));
    }
    let mut iter = args.into_iter();
    let (Some(arg0), None) = (iter.next(), iter.next()) else {
        return Err(err("JumpToIndex expects a numeric index"));
    };
    let raw_index = match arg0 {
        mlua::Value::Integer(n) => n as f64,
        mlua::Value::Number(n) => n,
        _ => return Err(err("JumpToIndex expects a numeric index")),
    };
    if !raw_index.is_finite() {
        return Err(err("JumpToIndex index must be finite"));
    }
    let index = raw_index.trunc() as i64;
    let (pages, Some(cur)) = resolve_page_layout_pages(ctx, id).map_err(err)? else {
        return Ok(mlua::MultiValue::new());
    };
    let len = pages.len() as i64;
    let circular = read_bool(ctx, id, "Circular", false);
    let target = if circular {
        index.rem_euclid(len) as usize
    } else {
        index.clamp(0, len - 1) as usize
    };
    transition_page_layout(lua, ctx, id, &pages, cur, target)?;
    Ok(mlua::MultiValue::new())
}

fn apply_layout(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    _args: mlua::MultiValue,
) -> mlua::Result<mlua::MultiValue> {
    let valid = ctx.borrow().nodes.class_name(id).is_some_and(|c| {
        matches!(
            c,
            "UIListLayout" | "UIGridLayout" | "UIPageLayout" | "UITableLayout"
        )
    });
    if !valid {
        return Err(err(
            "ApplyLayout requires UIListLayout, UIGridLayout, UIPageLayout, or UITableLayout",
        ));
    }
    run_custom_sort(lua, ctx, id)?;
    // Layout is derived lazily from the current world, so resolving content
    // size performs the same bounded layout pass used by all geometry reads.
    let _ = absolute_content_size(lua, ctx, id)?;
    Ok(mlua::MultiValue::new())
}

const CUSTOM_SORT_REGISTRY: &str = "Rove.CustomSortFunctions";

/// SetCustomSortFunction is deprecated and still does something. With
/// SortOrder Custom it sorts the layout's items at once, and ApplyLayout
/// sorts them again; a layout pass on its own never calls the function, and
/// under another SortOrder nothing is called. The function is called with
/// two nils, so all it can do is answer true or false. The sort is a merge
/// sort from the bottom up over the items in the order they joined the
/// container (whatever order the layout had): neighbours are merged into
/// pairs, pairs into fours and so on, and each call asks whether the next
/// item of the right run goes before the next of the left one. For items
/// made d, b, e, a, c, a function that always answers true is called five
/// times and leaves them c, a, e, b, d; one that always answers false is
/// called eight times and leaves them d, b, e, a, c; answers true, false,
/// true, ... take seven calls and give e, c, b, a, d. An answer that is no
/// boolean raises "Custom sort callback did not return bool", an error in
/// the function "Custom sort callback generated an error: <message>", nil
/// for the function "Empty sort function", and a value that is no function
/// "Unable to cast double to Function"; the items stay as they were then
/// (real 0.751 client, 24 Dec 2026, probes gui10, gui11 and gui12).
fn set_custom_sort_function(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    args: mlua::MultiValue,
) -> mlua::Result<mlua::MultiValue> {
    let callback = match args.into_iter().next() {
        None | Some(mlua::Value::Nil) => mlua::Value::Nil,
        Some(function @ mlua::Value::Function(_)) => function,
        Some(other) => {
            return Err(err(format!(
                "Unable to cast {} to Function",
                super::arg_cast::cast_source_name(lua, &other)
            )))
        }
    };
    let table = match lua.named_registry_value::<Option<mlua::Table>>(CUSTOM_SORT_REGISTRY)? {
        Some(table) => table,
        None => {
            let table = lua.create_table()?;
            lua.set_named_registry_value(CUSTOM_SORT_REGISTRY, &table)?;
            table
        }
    };
    let empty = callback.is_nil();
    table.raw_set(id, callback)?;
    if empty && read_enum(ctx, id, "SortOrder", 0) == 1 {
        return Err(err("Empty sort function"));
    }
    run_custom_sort(lua, ctx, id)?;
    Ok(mlua::MultiValue::new())
}

fn run_custom_sort(lua: &mlua::Lua, ctx: &WorldRef, id: &str) -> mlua::Result<()> {
    let Some(table) = lua.named_registry_value::<Option<mlua::Table>>(CUSTOM_SORT_REGISTRY)? else {
        return Ok(());
    };
    let mlua::Value::Function(callback) = table.raw_get::<mlua::Value>(id)? else {
        return Ok(());
    };
    if !ctx.borrow().nodes.is_live(id) {
        table.raw_set(id, mlua::Value::Nil)?;
        return Ok(());
    }
    if read_enum(ctx, id, "SortOrder", 0) != 1 {
        return Ok(());
    }
    let Some(container) = parent(ctx, id) else { return Ok(()) };
    let mut order = layout_memory::gui_objects(&ctx.borrow(), &container);
    let right_first = || -> mlua::Result<bool> {
        match callback.call::<mlua::Value>((mlua::Value::Nil, mlua::Value::Nil)) {
            Ok(mlua::Value::Boolean(answer)) => Ok(answer),
            Ok(_) => Err(err("Custom sort callback did not return bool")),
            Err(error) => {
                let message = match &error {
                    mlua::Error::RuntimeError(message) => message.clone(),
                    other => other.to_string(),
                };
                let message = message.split("\nstack traceback:").next().unwrap_or_default();
                Err(err(format!("Custom sort callback generated an error: {message}")))
            }
        }
    };
    let mut width = 1;
    while width < order.len() {
        let mut merged = Vec::with_capacity(order.len());
        for run in order.chunks(2 * width) {
            let (left, right) = run.split_at(width.min(run.len()));
            let (mut l, mut r) = (0, 0);
            while l < left.len() && r < right.len() {
                if right_first()? {
                    merged.push(Arc::clone(&right[r]));
                    r += 1;
                } else {
                    merged.push(Arc::clone(&left[l]));
                    l += 1;
                }
            }
            merged.extend(left[l..].iter().cloned());
            merged.extend(right[r..].iter().cloned());
        }
        order = merged;
        width *= 2;
    }
    ctx.borrow().gui_memory.keep_custom_order(shared_id_for(ctx, id), order);
    // No property changed, so nothing else drops the boxes read before.
    forget_kept_tree(ctx, id);
    Ok(())
}
fn is_descendant(ctx: &WorldRef, id: &str, ancestor: &str) -> bool {
    if id == ancestor {
        return true;
    }
    let world = ctx.borrow();
    let mut cur = world.nodes.parent(id).flatten();
    let mut seen = 0;
    while let Some(node) = cur {
        if node == ancestor {
            return true;
        }
        seen += 1;
        if seen >= MAX_DEPTH {
            return false;
        }
        cur = world.nodes.parent(&node).flatten();
    }
    false
}
// Project the active lens and lighting only on a world request. The browser
// uses the lens in script mode; orbit and follow keep their own camera.
fn project_view(ctx: &WorldRef, frame: &mut Json) {
    if let Some(id) = super::camera::current_camera(ctx).filter(|id| ctx.borrow().nodes.is_live(id))
    {
        let pose = part_frame(ctx, &id);
        if pose.get("$cframe").is_some() {
            let fov = number(&prop(ctx, &id, "FieldOfView", Json::Null), 70.).clamp(1., 120.);
            frame["camera"] = json!({"frame":pose, "fov":fov});
        }
    }
    let lighting = ctx.borrow().services.get("Lighting").cloned();
    if let Some(id) = lighting.filter(|id| ctx.borrow().nodes.is_live(id)) {
        let (clock, sun) = super::services::preview_sun(ctx, &id);
        let mut settings = json!({"ClockTime":clock, "sunDirection":sun});
        for name in [
            "Brightness",
            "GlobalShadows",
            "ShadowSoftness",
            "ExposureCompensation",
            "EnvironmentDiffuseScale",
            "EnvironmentSpecularScale",
            "Ambient",
            "OutdoorAmbient",
            "ColorShift_Top",
            "FogStart",
            "FogEnd",
            "FogColor",
        ] {
            let value = prop(ctx, &id, name, Json::Null);
            if value.is_number() || value.is_boolean() || value.get("$color3").is_some() {
                settings[name] = value;
            }
        }
        frame["lighting"] = settings;
    }
}

fn part_position(ctx: &WorldRef, id: &str) -> Option<Json> {
    let pos = prop(ctx, id, "Position", Json::Null);
    if pos.get("$vector3").is_some() {
        return Some(pos);
    }
    let frame = prop(ctx, id, "CFrame", Json::Null);
    let p = frame.get("$cframe").and_then(|v| v.get("position"))?;
    (p.as_array().is_some_and(|a| a.len() == 3)).then(|| json!({"$vector3":p}))
}
fn part_frame(ctx: &WorldRef, id: &str) -> Json {
    prop(ctx, id, "CFrame", Json::Null)
}
/// AbsoluteCanvasSize of the ScrollingFrame `id` whose box is `outer`.
/// Read on a real 0.751 client, 24 Dec 2026 (probes gui14 to gui16), for a
/// 378x166 frame with ScrollBarThickness 10 and a border of 1:
///
/// - The canvas is CanvasSize (its Scale is of the frame's parent) and never
///   under the frame itself: CanvasSize 0, 0 reads 378, 166.
/// - AutomaticCanvasSize adds what the children ask along its axes, each
///   measured against the frame (see `held_area`): a list of 34.86,
///   112.88 and 1 tall items with Padding 3 reads 378, 166, six such 378,
///   256.04, and five 100 tall ones under PaddingTop 7 and PaddingBottom 11
///   378, 530. A child that sizes itself asks for the first stage of its own
///   measurement (see `automatic_size_in_room`): a {1,0},{0.5,0} AutomaticSize
///   frame holding a {1,0},{3,0} child reads 747 tall in a canvas of 249.
///   Only Offset positions and Offset padding count: a {0.5,0},{0.5,0} child
///   at {0,0},{3,0} sits at 498 in a canvas of 332, and PaddingTop {0.1,0}
///   with PaddingBottom {0.2,0} around a 498 tall child leaves 378, 498.
/// - A scroll bar that takes room from the canvas (VerticalScrollBarInset
///   Always, or ScrollBar while the bar shows) narrows it by the bar and the
///   border, 378 to 367, and adds the bar to what the children ask across: a
///   300 wide child reads 367, 378 wide 388 and 500 wide 510. The same holds
///   down the canvas for HorizontalScrollBarInset (a 500 tall child: 510).
fn scroll_canvas_scratch(
    ctx: &WorldRef,
    id: &str,
    id_shared: &Arc<str>,
    outer: Box2,
    scratch: &mut LayoutScratch,
) -> [f64; 2] {
    let [_, _, w, h] = scroll_canvas_parts(ctx, id, id_shared, outer, scratch);
    [w, h]
}

/// What a ScrollingFrame's canvas would be were it not at least the frame:
/// CanvasSize and, with AutomaticCanvasSize, what the children ask (see
/// `scroll_canvas_scratch`). The scroll bars go by this: a 378x166 frame
/// whose canvas reads 378, 256.04 (CanvasSize 0, 0 and children 256.04 tall)
/// shows the vertical bar alone, AbsoluteWindowSize 367, 166, though the
/// canvas is wider than that window, and CanvasPosition 50, 5000 in a canvas
/// reading 378, 1000 becomes 0, 834 (real 0.751 client, 24 Dec 2026, probe
/// gui14).
fn scroll_canvas_extent_scratch(
    ctx: &WorldRef,
    id: &str,
    id_shared: &Arc<str>,
    outer: Box2,
    scratch: &mut LayoutScratch,
) -> [f64; 2] {
    let [w, h, _, _] = scroll_canvas_parts(ctx, id, id_shared, outer, scratch);
    [w, h]
}

/// `scroll_canvas_extent_scratch` and then `scroll_canvas_scratch`.
fn scroll_canvas_parts(
    ctx: &WorldRef,
    id: &str,
    id_shared: &Arc<str>,
    outer: Box2,
    scratch: &mut LayoutScratch,
) -> [f64; 4] {
    let key = {
        let [x, y, w, h, scale] = area_key_bits(outer);
        (Arc::clone(id_shared), [x, y, w, h, scale, outer.grown[0].to_bits(), outer.grown[1].to_bits()])
    };
    if let Some(parts) = scratch.canvas_memo.get(&key) {
        return *parts;
    }
    let reads_before = scratch.provisional_reads;
    let (sx, sy) = {
        let world = ctx.borrow();
        read_prop_parsed(&world, id, "CanvasSize", udim2).unwrap_or(([0., 0.], [0., 2.]))
    };
    let mut extent = [
        (sx[0] * outer.basis[0] + sx[1] * outer.scale).max(0.),
        (sy[0] * outer.basis[1] + sy[1] * outer.scale).max(0.),
    ];
    let automatic = read_enum(ctx, id, "AutomaticCanvasSize", 0);
    let content = if automatic == 0 {
        [0.; 2]
    } else {
        let known = [extent[0].max(outer.w), extent[1].max(outer.h)];
        canvas_content(ctx, id, id_shared, outer, known, scratch)
    };
    let bar_scale = if outer.scale.is_finite() && outer.scale > 0. { outer.scale } else { 1. };
    let thickness = read_f64(ctx, id, "ScrollBarThickness", 12.).max(0.) * bar_scale;
    let bar = thickness + read_f64(ctx, id, "BorderSizePixel", 1.).max(0.) * bar_scale;
    let inset_down = read_enum(ctx, id, "VerticalScrollBarInset", 0);
    let inset_across = read_enum(ctx, id, "HorizontalScrollBarInset", 0);
    let mut takes = [inset_down == 2, inset_across == 2];
    if inset_down == 1 || inset_across == 1 {
        let axes = {
            let world = ctx.borrow();
            read_prop_parsed(&world, id, "ScrollingDirection", |v| Some(scrolling_axes(v))).unwrap_or((true, true))
        };
        let mut asked = extent;
        if automatic & 1 != 0 {
            asked[0] = asked[0].max(content[0]);
        }
        if automatic & 2 != 0 {
            asked[1] = asked[1].max(content[1]);
        }
        let [across, down] = scroll_bars_shown(axes, asked, [outer.w, outer.h], bar);
        takes[0] |= inset_down == 1 && down;
        takes[1] |= inset_across == 1 && across;
    }
    if automatic & 1 != 0 {
        extent[0] = extent[0].max(content[0] + if takes[0] { thickness } else { 0. });
    }
    if automatic & 2 != 0 {
        extent[1] = extent[1].max(content[1] + if takes[1] { thickness } else { 0. });
    }
    let parts = [
        extent[0],
        extent[1],
        extent[0].max(outer.w - if takes[0] { bar } else { 0. }),
        extent[1].max(outer.h - if takes[1] { bar } else { 0. }),
    ];
    if scratch.provisional_reads == reads_before && scratch.canvas_memo.len() < 4096 {
        scratch.canvas_memo.insert(key, parts);
    }
    parts
}

/// What the children of the ScrollingFrame `id` ask its canvas for (see
/// `scroll_canvas_extent_scratch`). `known` is the canvas as far as
/// CanvasSize and the frame give it.
fn canvas_content(
    ctx: &WorldRef,
    id: &str,
    id_shared: &Arc<str>,
    outer: Box2,
    known: [f64; 2],
    scratch: &mut LayoutScratch,
) -> [f64; 2] {
    ensure_modifiers(ctx, id, id_shared, scratch);
    let (padding_id, list_id, grid_id, children_range) = {
        let m = scratch.modifiers.get(id_shared.as_ref()).unwrap();
        (
            m.padding.clone(),
            m.list_layout.clone(),
            m.grid_layout.clone(),
            m.gui_children_range,
        )
    };
    // Offsets alone, [left, right, top, bottom].
    let mut pad = [0.; 4];
    if let Some(ref padding) = padding_id {
        for (side, name) in ["PaddingLeft", "PaddingRight", "PaddingTop", "PaddingBottom"].into_iter().enumerate() {
            pad[side] = read_udim(ctx, padding, name, 0., outer.scale).unwrap_or(0.);
        }
    }
    // What a child's Scale is of here: the frame, as it was before its own
    // AutomaticSize grew it; under a list or a grid, less the padding. Five
    // 100 tall items and a {1,0},{0.5,0} one in a list with Padding 3 under
    // PaddingTop 7 and PaddingBottom 11 read a canvas of 607 in a 166 tall
    // frame: the last counts as 74, half of 148, though it is laid out 83
    // tall (real 0.751 client, 24 Dec 2026, probe gui14).
    let mut area = outer;
    area.w -= outer.grown[0];
    area.h -= outer.grown[1];
    area.grown = [0.; 2];
    if list_id.is_some() || grid_id.is_some() {
        if let Some(ref padding) = padding_id {
            let sides = padding_sides(ctx, padding, known[0], known[1], area.scale);
            pad_area(&mut area, sides);
        }
    }
    let display = DisplayInfo::from_world(&ctx.borrow());
    // Each child that is shown, with the size it asks for.
    let mut asked: Vec<(GuiObjectLayoutProps, [f64; 2])> = Vec::new();
    scratch.measuring += 1;
    for idx in children_range.0..children_range.1 {
        let child = Arc::clone(&scratch.gui_children_arena[idx as usize]);
        let props = ensure_gui_props(ctx, &child, &child, scratch);
        if !props.visible {
            continue;
        }
        let Some((size_x, size_y)) = props.size else { continue };
        ensure_modifiers(ctx, &child, &child, scratch);
        let (own_scale, child_sc, child_aspect) = {
            let m = scratch.modifiers.get(child.as_ref()).unwrap();
            (
                if m.ui_scale.is_finite() && m.ui_scale >= 0. { m.ui_scale } else { 1. },
                m.size_constraint,
                m.aspect_constraint,
            )
        };
        let constraint = props.size_constraint;
        let mut w = (size_x[0] * (if constraint == 2 { area.h } else { area.w }) + size_x[1] * area.scale).max(0.)
            * own_scale;
        let mut h = (size_y[0] * (if constraint == 1 { area.w } else { area.h }) + size_y[1] * area.scale).max(0.)
            * own_scale;
        if let Some(sc) = child_sc {
            let (min, max) = sc.bounds_at_scale(area.scale * own_scale);
            w = w.clamp(min[0], max[0]);
            h = h.clamp(min[1], max[1]);
        }
        if props.automatic_size != 0 && grid_id.is_none() {
            if let Some(position) = props.position {
                let base = Box2 { w, h, scale: area.scale * own_scale, attached: true, ..Box2::default() };
                if let Ok(grown) = automatic_size(
                    ctx,
                    &child,
                    &child,
                    display,
                    (id, outer, area),
                    position,
                    layout_anchor(props.anchor),
                    own_scale,
                    props.automatic_size,
                    base,
                    scratch,
                ) {
                    w = grown.w;
                    h = grown.h;
                }
            }
        }
        if let Some(aspect) = child_aspect {
            let _ = apply_aspect_ratio_mod(aspect, &mut w, &mut h, true);
        }
        if w.is_finite() && h.is_finite() {
            asked.push((props, [w, h]));
        }
    }
    scratch.measuring -= 1;
    let mut content = [0.0f64; 2];
    if let Some(ref layout) = list_id {
        let direction = read_enum(ctx, layout, "FillDirection", 1);
        let room = if direction == 0 { area.w } else { area.h };
        let gap = read_udim(ctx, layout, "Padding", room, area.scale).unwrap_or(0.);
        let wraps = read_bool(ctx, layout, "Wraps", false);
        let mut lines: Vec<(f64, f64)> = Vec::new();
        let mut main = 0.;
        let mut cross = 0.;
        let mut any = false;
        for (_, [w, h]) in &asked {
            let (m, c) = if direction == 0 { (*w, *h) } else { (*h, *w) };
            if wraps && any && main + gap + m > room {
                lines.push((main, cross));
                main = 0.;
                cross = 0.;
                any = false;
            }
            main += if any { gap + m } else { m };
            any = true;
            cross = cross.max(c);
        }
        if any {
            lines.push((main, cross))
        }
        let main_extent = lines.iter().map(|line| line.0).fold(0., f64::max);
        let cross_extent =
            lines.iter().map(|line| line.1).sum::<f64>() + gap * lines.len().saturating_sub(1) as f64;
        content = if direction == 0 { [main_extent, cross_extent] } else { [cross_extent, main_extent] };
    } else if let Some(ref layout) = grid_id {
        let (x, y, px, py) = {
            let world = ctx.borrow();
            let cs = read_prop_parsed(&world, layout, "CellSize", udim2)
                .unwrap_or(([0., 100.], [0., 100.]));
            let cp = read_prop_parsed(&world, layout, "CellPadding", udim2)
                .unwrap_or(([0., 5.], [0., 5.]));
            (cs.0, cs.1, cp.0, cp.1)
        };
        let cw = (x[0] * area.w + x[1] * area.scale).max(1.);
        let ch = (y[0] * area.h + y[1] * area.scale).max(1.);
        let dx = px[0] * area.w + px[1] * area.scale;
        let dy = py[0] * area.h + py[1] * area.scale;
        let count = asked.len();
        let direction = read_enum(ctx, layout, "FillDirection", 0);
        let (main_size, cell, gap) = if direction == 0 {
            (area.w, cw, dx)
        } else {
            (area.h, ch, dy)
        };
        let capacity = if cell + gap > 0. {
            ((main_size + gap) / (cell + gap)).floor().max(1.) as usize
        } else {
            count.max(1)
        };
        let limit = read_f64(ctx, layout, "FillDirectionMaxCells", 0.);
        let cap = if limit > 0. {
            capacity.min(limit as usize)
        } else {
            capacity
        };
        let main_count = count.min(cap.max(1));
        let cross_count = count.div_ceil(cap.max(1));
        let (columns, rows) = if direction == 0 {
            (main_count, cross_count)
        } else {
            (cross_count, main_count)
        };
        content[0] = if columns == 0 { 0. } else { columns as f64 * cw + (columns - 1) as f64 * dx };
        content[1] = if rows == 0 { 0. } else { rows as f64 * ch + (rows - 1) as f64 * dy };
    } else {
        for (props, [w, h]) in &asked {
            let Some((pos_x, pos_y)) = props.position else { continue };
            let anchor = layout_anchor(props.anchor);
            content[0] = content[0].max(pos_x[1] * area.scale - anchor[0] * w + w);
            content[1] = content[1].max(pos_y[1] * area.scale - anchor[1] * h + h);
        }
    }
    [content[0] + pad[0] + pad[1], content[1] + pad[2] + pad[3]]
}

fn project_parts(ctx: &WorldRef, frame: &mut Json) {
    let w = ctx.borrow();
    let Some(workspace) = w.services.get("Workspace") else {
        return;
    };
    let owner = local_player(ctx).map(|id| prop(ctx, &id, "Character", Json::Null));
    let local = owner.as_ref().and_then(|v| v["$ref"].as_str());
    let mut preview = w.preview_parts.borrow_mut();
    let PreviewParts { order: cache, rows } = &mut *preview;
    let check = preview_cache_check();
    rows.begin(&w, local);
    let styled = w.styling.styles_any(&w);
    let order = PartOrder::get(cache, &w, workspace, local);
    let mut bytes = 512usize;
    let mut parts = Vec::with_capacity(order.count.min(MAX_PARTS));
    for (id, own) in order.parts(&w) {
        if parts.len() == MAX_PARTS {
            break;
        }
        let row = match rows.get(&w, id, own, styled) {
            Some(row) if !check => row,
            kept => {
                let mut deps = Vec::new();
                let row = project_part(ctx, &w, id, own, &mut deps);
                if kept.is_some_and(|kept| kept != row) {
                    PREVIEW_CACHE_MISMATCHES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    eprintln!("[preview] kept part row differs from a fresh one: {id}");
                }
                rows.keep(&w, id, own, row.clone(), deps);
                row
            }
        };
        let Some(row) = row else {
            continue;
        };
        if let Some(focus) = &row.focus {
            frame["focus"] = focus.clone();
        }
        if row.mesh_bound {
            increment(frame, "meshBounds")
        }
        let Some(size) = row.bytes.filter(|size| *size <= MAX_BYTES - bytes) else {
            break;
        };
        bytes += size;
        parts.push(row.part);
    }
    frame["skippedParts"] = json!(order.count - parts.len());
    frame["parts"] = Json::Array(parts);
    if !order.cacheable() {
        *cache = None;
    }
}

/// Parts the preview lists, and their rows from earlier renders.
#[derive(Default)]
pub(in crate::rust_host) struct PreviewParts {
    order: Option<Box<PartOrder>>,
    rows: part_projections::PartProjections,
}

/// Kept rows found different from a fresh projection (`ROVE_PREVIEW_CACHE_CHECK=1`).
pub(crate) static PREVIEW_CACHE_MISMATCHES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// With `ROVE_PREVIEW_CACHE_CHECK=1`, every kept row is rebuilt and compared.
fn preview_cache_check() -> bool {
    #[cfg(test)]
    if PREVIEW_CHECK_IN_TESTS.with(|on| on.get()) {
        return true;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ROVE_PREVIEW_CACHE_CHECK").is_some_and(|v| v == "1"))
}
#[cfg(test)]
thread_local! {
    pub(super) static PREVIEW_CHECK_IN_TESTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// One part's preview row. `deps`: every node read, for the row cache.
fn project_part(
    ctx: &WorldRef,
    w: &world::World,
    id: &str,
    own: bool,
    deps: &mut Vec<Box<str>>,
) -> Option<part_projections::Row> {
    let mut focus = None;
    deps.push(id.into());
    let Some(position) = part_position(ctx, id) else {
        return None;
    };
    let size = prop(ctx, id, "Size", Json::Null);
    if size.get("$vector3").is_none() {
        return None;
    }
    let name = header_name_string(ctx, id);
    let cls = w.nodes.class_name(id).unwrap_or_default();
    if own && name == "HumanoidRootPart" {
        focus = Some(position.clone());
    }
    let mut part = Json::Object(serde_json::Map::with_capacity(15));
    part["id"] = Json::String(id.into());
    if own {
        part["characterPart"] = Json::String(name.clone());
    }
    part["name"] = Json::String(name);
    part["class"] = Json::String(cls.into());
    part["position"] = position;
    part["size"] = size;
    part["color"] = prop_with(ctx, id, "Color", || json!({"$color3":[0.64,0.64,0.64]}));
    part["transparency"] = prop(ctx, id, "Transparency", json!(0));
    part["localTransparency"] = prop(ctx, id, "LocalTransparencyModifier", json!(0));
    part["material"] = prop(ctx, id, "Material", json!(256));
    part["reflectance"] = prop(ctx, id, "Reflectance", json!(0));
    part["castShadow"] = prop(ctx, id, "CastShadow", Json::Bool(true));
    part["shape"] = prop(ctx, id, "Shape", json!(1));
    part["own"] = Json::Bool(own);
    let cf = part_frame(ctx, id);
    if !cf.is_null() {
        part["frame"] = cf;
    }
    if cls == "MeshPart" {
        let mut mesh = json!({"class":"MeshPart","id":prop(ctx,id,"MeshId",json!("")),"texture":prop(ctx,id,"TextureID",json!("")),"size":prop(ctx,id,"MeshSize",Json::Null)});
        if mesh["id"].as_str().unwrap_or("").is_empty() {
            mesh["id"] = prop(ctx, id, "MeshContent", json!(""));
        }
        if mesh["texture"].as_str().unwrap_or("").is_empty() {
            mesh["texture"] = prop(ctx, id, "TextureContent", json!(""));
        }
        part["mesh"] = mesh;
    }
    if own {
        if let Some(model) = parent(ctx, id) {
            let held = world::children(ctx, &model);
            deps.push(model.as_str().into());
            deps.extend(held.iter().map(|child| Box::<str>::from(child.as_str())));
            if held
                .iter()
                .any(|child| class(ctx, child) == "Humanoid")
            {
                let mut clothing = json!({});
                for child in held {
                    let class = class(ctx, &child);
                    let (key, property) = match class.as_str() {
                        "Shirt" => ("shirt", "ShirtTemplate"),
                        "Pants" => ("pants", "PantsTemplate"),
                        "ShirtGraphic" => ("graphic", "Graphic"),
                        _ => continue,
                    };
                    let value = prop(ctx, &child, property, json!(""));
                    if value.as_str().is_some_and(|v| !v.is_empty()) {
                        clothing[key] = value;
                    }
                }
                if clothing.as_object().is_some_and(|v| !v.is_empty()) {
                    part["clothing"] = clothing;
                }
            }
        }
    }
    for child in world::children(ctx, id) {
        deps.push(child.as_str().into());
        let child_class = class(ctx, &child);
        if child_class == "SurfaceAppearance" && cls == "MeshPart" {
            let mut appearance = json!({"color":prop(ctx,&child,"Color",json!({"$color3":[1,1,1]})),"alphaMode":prop(ctx,&child,"AlphaMode",json!(0))});
            if ctx.borrow().assets.active() {
                appearance["sourceId"] = json!(child);
            }
            if read_enum(ctx, &child, "ResampleMode", 0) == 1 {
                appearance["pixelated"] = json!(true);
            }
            for (out, key) in [
                ("colorMap", "ColorMap"),
                ("normalMap", "NormalMap"),
                ("roughnessMap", "RoughnessMap"),
                ("metalnessMap", "MetalnessMap"),
            ] {
                let value = prop(ctx, &child, key, json!(""));
                let content = prop(ctx, &child, &format!("{key}Content"), json!(""));
                let selected = if value.as_str().is_some_and(|v| !v.is_empty()) {
                    value
                } else {
                    super::reflection::as_address(content)
                };
                if selected.as_str().is_some_and(|v| !v.is_empty()) {
                    appearance[out] = selected;
                }
            }
            let emissive = prop(ctx, &child, "EmissiveMaskContent", Json::Null);
            let mask = super::reflection::as_address(emissive.clone());
            if mask.as_str().is_some_and(|v| !v.is_empty())
                || emissive["$content"]["source_type"] == 2
            {
                appearance["emissiveMap"] = mask;
                appearance["emissiveStrength"] =
                    prop(ctx, &child, "EmissiveStrength", json!(1));
                appearance["emissiveTint"] =
                    prop(ctx, &child, "EmissiveTint", json!({"$color3":[1,1,1]}));
            }
            part["appearance"] = appearance;
        }
        if matches!(
            child_class.as_str(),
            "SpecialMesh" | "BlockMesh" | "CylinderMesh"
        ) {
            part["mesh"] = json!({"class":child_class,"type":prop(ctx,&child,"MeshType",json!(0)),"id":prop(ctx,&child,"MeshId",json!("")),"texture":prop(ctx,&child,"TextureId",json!("")),"scale":prop(ctx,&child,"Scale",json!({"$vector3":[1,1,1]})),"offset":prop(ctx,&child,"Offset",json!({"$vector3":[0,0,0]})),"vertexColor":prop(ctx,&child,"VertexColor",json!({"$vector3":[1,1,1]}))});
        }
        if matches!(child_class.as_str(), "Decal" | "Texture")
            && part
                .get("decals")
                .and_then(Json::as_array)
                .is_none_or(|a| a.len() < 12)
        {
            if !part.get("decals").is_some() {
                part["decals"] = json!([])
            }
            let mut texture = prop(ctx, &child, "ColorMap", json!(""));
            if texture.as_str().is_none_or(str::is_empty) {
                texture = prop(ctx, &child, "Texture", json!(""));
            }
            let mut decal = json!({
                "id": child, "class": child_class, "texture": texture,
                "face": prop(ctx, &child, "Face", json!(5)),
                "color": prop(ctx, &child, "Color3", json!({"$color3":[1,1,1]})),
                "transparency": prop(ctx, &child, "Transparency", json!(0)),
                "tileU": prop(ctx, &child, "StudsPerTileU", json!(2)),
                "tileV": prop(ctx, &child, "StudsPerTileV", json!(2)),
            });
            if read_enum(ctx, &child, "ResampleMode", 0) == 1 {
                decal["pixelated"] = json!(true);
            }
            part["decals"].as_array_mut().unwrap().push(decal);
        }
    }
    let mesh_bound = matches!(cls, "MeshPart" | "UnionOperation");
    let bytes = crate::render_projection::bounded_json_byte_len(&part, MAX_BYTES).ok();
    Some(part_projections::Row { part, bytes, focus, mesh_bound })
}

/// Create GUI/engine bindings that are backed by data in the current snapshot.
pub fn install(lua: &mlua::Lua, ctx: &WorldRef) -> mlua::Result<()> {
    momentum::install(ctx);
    world::register_getter(ctx, "TextBounds", text_bounds);
    world::register_getter(ctx, "TextFits", text_fits);
    world::register_setter(ctx, "TextBounds", readonly_text_metric);
    world::register_setter(ctx, "TextFits", readonly_text_metric);
    world::register_getter(ctx, "AbsoluteSize", absolute_size);
    world::register_getter(ctx, "AbsolutePosition", absolute_position);
    world::register_getter(ctx, "AbsoluteRotation", absolute_rotation);
    world::register_getter(ctx, "AbsoluteCanvasSize", absolute_canvas_size);
    world::register_getter(ctx, "AbsoluteWindowSize", absolute_window_size);
    world::register_getter(ctx, "CanvasPosition", canvas_position);
    world::register_getter(ctx, "AbsoluteContentSize", absolute_content_size);
    world::register_getter(ctx, "AbsoluteCellSize", absolute_cell_size);
    world::register_getter(ctx, "AbsoluteCellCount", absolute_cell_count);
    world::register_getter(ctx, "CursorPosition", cursor_position);
    world::register_getter(ctx, "SelectionStart", selection_start);
    world::register_setter(ctx, "CursorPosition", set_cursor_position);
    world::register_setter(ctx, "SelectionStart", set_selection_start);
    world::register_setter(ctx, "CanvasPosition", set_canvas_position);
    world::register_getter(ctx, "CurrentPage", page_layout_current_page);
    world::register_setter(ctx, "CurrentPage", readonly_current_page);
    install_selection(ctx);
    for (method, key) in [("GetReferencePosition", "Position"), ("GetReferenceRotation", "Rotation")] {
        world::register_method_closure(ctx, "UIDragDetector", method, move |lua, ctx, id, _| {
            let value = ui_drag_reference(ctx, id)
                .map(|node| prop(ctx, &node, key, Json::Null))
                .filter(|value| !value.is_null())
                .or_else(|| world::instance_new_default("Frame", key))
                .ok_or_else(|| err("Missing drag reference property"))?;
            Ok(mlua::MultiValue::from_vec(vec![super::values::from_json(lua, &value)?]))
        });
    }
    world::register_method(ctx, "GuiService", "GetGuiInset", get_gui_inset);
    world::register_method(ctx, "GuiService", "GetInsetArea", get_inset_area);
    let notify = Rc::new(std::cell::Cell::new(true));
    let read_notify = notify.clone();
    world::register_method_closure(ctx, "GuiService", "GetGameplayPausedNotificationEnabled", move |_, _, _, _| {
        Ok(mlua::MultiValue::from_vec(vec![mlua::Value::Boolean(read_notify.get())]))
    });
    world::register_method_closure(ctx, "GuiService", "SetGameplayPausedNotificationEnabled", move |_, _, _, args| {
        let Some(mlua::Value::Boolean(value)) = args.front() else {
            return Err(err("Argument 1 missing or nil"));
        };
        notify.set(*value);
        Ok(mlua::MultiValue::new())
    });
    world::register_method(
        ctx,
        "GuiService",
        "GetScreenResolution",
        get_screen_resolution,
    );
    for name in [
        "SetMenuIsOpen",
        "SetEmotesMenuOpen",
        "SetBadgeVisibility",
        "SetTopbarTransparency",
        "SetUiMode",
    ] {
        world::register_method(ctx, "GuiService", name, gui_service_noop);
    }
    for class_name in ["BasePlayerGui", "PlayerGui", "CoreGui", "LayerCollector"] {
        world::register_method(
            ctx,
            class_name,
            "GetGuiObjectsAtPosition",
            gui_objects_at_position,
        );
    }
    world::register_method(ctx, "TextBox", "CaptureFocus", textbox_capture_focus);
    world::register_method(ctx, "TextBox", "ReleaseFocus", textbox_release_focus);
    world::register_method(ctx, "TextBox", "IsFocused", textbox_is_focused);
    world::register_getter(ctx, "ZIndexBehavior", get_zindex_behavior);
    world::register_setter(ctx, "ZIndexBehavior", set_zindex_behavior);
    world::register_setter(ctx, "PixelsPerStud", set_pixels_per_stud);
    for key in ["MinSize", "MaxSize"] {
        world::register_keyed_getter(ctx, key, get_size_constraint_property);
        world::register_keyed_setter(ctx, key, set_size_constraint_property);
    }
    for key in ["MinTextSize", "MaxTextSize"] {
        world::register_keyed_getter(ctx, key, get_text_size_constraint_property);
        world::register_keyed_setter(ctx, key, set_text_size_constraint_property);
    }
    for key in [
        "TouchControlsEnabled",
        "ReducedMotionEnabled",
        "MenuIsOpen",
        "SelectedCoreObject",
        "TopbarInset",
        "ViewportSizeInMM",
        "PreferredTextSize",
        "DisplayScalingMode",
        "ViewportDisplaySize",
        "PreferredTransparency",
        "IsModalDialog",
        "IsWindows",
    ] {
        world::register_keyed_getter(ctx, key, gui_service_property);
    }
    world::register_method(ctx, "GuiService", "IsTenFootInterface", is_ten_foot_interface);
    world::register_method(ctx, "UIListLayout", "ApplyLayout", apply_layout);
    world::register_method(ctx, "UIGridLayout", "ApplyLayout", apply_layout);
    world::register_method(ctx, "UIPageLayout", "ApplyLayout", apply_layout);
    world::register_method(ctx, "UITableLayout", "ApplyLayout", apply_layout);
    for class in ["UIListLayout", "UIGridLayout", "UIPageLayout", "UITableLayout"] {
        world::register_method(ctx, class, "SetCustomSortFunction", set_custom_sort_function);
    }
    world::register_method(ctx, "UIPageLayout", "Next", page_layout_next);
    world::register_method(ctx, "UIPageLayout", "Previous", page_layout_previous);
    world::register_method(ctx, "UIPageLayout", "JumpTo", page_layout_jump_to);
    world::register_method(ctx, "UIPageLayout", "JumpToIndex", page_layout_jump_to_index);
    for key in [
        "AbsoluteSize",
        "AbsolutePosition",
        "AbsoluteRotation",
        "AbsoluteCanvasSize",
        "AbsoluteWindowSize",
        "AbsoluteContentSize",
        "AbsoluteCellSize",
        "AbsoluteCellCount",
    ] {
        world::register_setter(ctx, key, readonly_absolute);
    }
    // Font/line metadata is projected without guessing glyph widths.
    let _ = lua;
    Ok(())
}
fn get_zindex_behavior(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
) -> mlua::Result<Option<mlua::Value>> {
    if !world::is_a(ctx, id, "LayerCollector") {
        return Ok(None);
    }
    let stored = prop(
        ctx,
        id,
        "ZIndexBehavior",
        json!({"$enum":{"type":"ZIndexBehavior","name":"Global","value":0}}),
    );
    let value = match enum_value(&stored).unwrap_or(0) {
        1 => json!({"$enum":{"type":"ZIndexBehavior","name":"Sibling","value":1}}),
        _ => json!({"$enum":{"type":"ZIndexBehavior","name":"Global","value":0}}),
    };
    super::values::from_json(lua, &value).map(Some)
}
fn set_zindex_behavior(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    value: mlua::Value,
) -> mlua::Result<bool> {
    if !world::is_a(ctx, id, "LayerCollector") {
        return Ok(false);
    }
    let mlua::Value::UserData(ref item) = value else {
        return Err(err("ZIndexBehavior requires Enum.ZIndexBehavior"));
    };
    if !super::enums::enum_item_matches(item, "ZIndexBehavior")? {
        return Err(err("ZIndexBehavior requires Enum.ZIndexBehavior"));
    }
    let encoded = super::values::to_json(lua, &value)?;
    world::set_property(lua, ctx, id, "ZIndexBehavior", encoded)?;
    Ok(true)
}
fn get_size_constraint_property(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
) -> mlua::Result<Option<mlua::Value>> {
    if class(ctx, id) != "UISizeConstraint" {
        return Ok(None);
    }
    let default = if key == "MinSize" {
        json!({"$vector2":[0,0]})
    } else {
        json!({"$vector2":[{"$number":"inf"},{"$number":"inf"}]})
    };
    let value = prop(ctx, id, key, default);
    super::values::from_json(lua, &value).map(Some)
}
fn set_size_constraint_property(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
    value: mlua::Value,
) -> mlua::Result<bool> {
    if class(ctx, id) != "UISizeConstraint" {
        return Ok(false);
    }
    let encoded = super::values::to_json(lua, &value)?;
    // Roblox (real 0.751 client): any Vector2 is stored as written, negative
    // components included (`MinSize = Vector2.new(1.5, -2.25)` reads back so)
    // and NaN too (`MaxSize = Vector2.new(0/0, math.huge)` reads NAN, INF).
    if vector2_any(&encoded).is_none() {
        return Err(err(format!("{key} requires Vector2")));
    }
    world::set_property(lua, ctx, id, key, encoded)?;
    Ok(true)
}
fn get_text_size_constraint_property(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
) -> mlua::Result<Option<mlua::Value>> {
    if class(ctx, id) != "UITextSizeConstraint" {
        return Ok(None);
    }
    let default = if key == "MinTextSize" {
        json!(1)
    } else {
        json!(100)
    };
    let value = prop(ctx, id, key, default);
    super::values::from_json(lua, &value).map(Some)
}
fn set_text_size_constraint_property(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
    value: mlua::Value,
) -> mlua::Result<bool> {
    if class(ctx, id) != "UITextSizeConstraint" {
        return Ok(false);
    }
    let raw = match value {
        mlua::Value::Integer(n) => n as f64,
        mlua::Value::Number(n) => n,
        _ => return Err(err(format!("{key} requires a number"))),
    };
    if !raw.is_finite() {
        return Err(err(format!("{key} must be finite")));
    }
    let clamped = (raw.round() as i64).clamp(1, 1000);
    world::set_property(lua, ctx, id, key, json!(clamped))?;
    Ok(true)
}
fn textbox_is_focusable(ctx: &WorldRef, id: &str) -> bool {
    class_is(ctx, id, "TextBox")
        && ctx.borrow().nodes.is_live(id)
        && is_visible(ctx, id)
        && read_bool(ctx, id, "Interactable", true)
}
fn fire_textbox_service_signal(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    signal_name: &str,
    id: &str,
) -> mlua::Result<()> {
    let service_id = ctx.borrow().services.get("UserInputService").cloned();
    if let Some(service_id) = service_id {
        let alive = ctx.borrow().nodes.is_live(&service_id);
        if alive {
            let mut args = mlua::MultiValue::new();
            args.push_back(world::instance(lua, ctx, id)?);
            super::signals::fire(lua, ctx, &service_id, signal_name, args)?;
        }
    }
    Ok(())
}
fn release_textbox_focus(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    submitted: bool,
) -> mlua::Result<()> {
    let is_current = ctx.borrow().focused_textbox.as_deref() == Some(id);
    if !is_current {
        return Ok(());
    }
    {
        let mut world = ctx.borrow_mut();
        world.focused_textbox = None;
        world.focused_text.clear();
        world.focused_text_revision = world.focused_text_revision.wrapping_add(1);
        world.focused_editor_revision = world.focused_editor_revision.wrapping_add(1);
        world.focused_cursor = -1;
        world.focused_anchor = -1;
    }
    let exists = ctx.borrow().nodes.contains_key(id);
    if exists {
        let args = mlua::MultiValue::from_vec(vec![
            mlua::Value::Boolean(submitted),
            mlua::Value::Nil,
        ]);
        super::signals::fire(lua, ctx, id, "FocusLost", args)?;
        fire_textbox_service_signal(lua, ctx, "TextBoxFocusReleased", id)?;
    }
    Ok(())
}
fn textbox_capture_focus(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    args: mlua::MultiValue,
) -> mlua::Result<mlua::MultiValue> {
    if class(ctx, id) != "TextBox" {
        return Err(err("CaptureFocus requires TextBox"));
    }
    if !args.is_empty() {
        return Err(err("CaptureFocus takes no arguments"));
    }
    if !textbox_is_focusable(ctx, id) {
        if ctx.borrow().focused_textbox.as_deref() == Some(id) {
            release_textbox_focus(lua, ctx, id, false)?;
        }
        return Ok(mlua::MultiValue::new());
    }
    let previous = ctx.borrow().focused_textbox.clone();
    if previous.as_deref() == Some(id) {
        return Ok(mlua::MultiValue::new());
    }
    if let Some(old_id) = previous {
        release_textbox_focus(lua, ctx, &old_id, false)?;
    }
    if !textbox_is_focusable(ctx, id) || ctx.borrow().focused_textbox.as_deref() == Some(id) {
        return Ok(mlua::MultiValue::new());
    }
    if let Some(other_id) = ctx.borrow().focused_textbox.clone() {
        release_textbox_focus(lua, ctx, &other_id, false)?;
    }
    let mut text = prop(ctx, id, "Text", json!(""))
        .as_str()
        .unwrap_or("")
        .to_owned();
    if flag(&prop(ctx, id, "ClearTextOnFocus", json!(true)), true)
        && flag(&prop(ctx, id, "TextEditable", json!(true)), true)
        && !text.is_empty()
    {
        world::set_property(lua, ctx, id, "Text", json!(""))?;
        text.clear();
    }
    {
        let mut world = ctx.borrow_mut();
        world.focused_textbox = Some(id.to_owned());
        world.focused_text = text.clone();
        world.focused_text_revision = world.focused_text_revision.wrapping_add(1);
        world.focused_editor_revision = 0;
        world.focused_cursor = text.len().saturating_add(1).min(4097) as i32;
        world.focused_anchor = -1;
    }
    super::input::suspend_driving(lua, ctx)?;
    super::signals::fire(lua, ctx, id, "Focused", mlua::MultiValue::new())?;
    fire_textbox_service_signal(lua, ctx, "TextBoxFocused", id)?;
    Ok(mlua::MultiValue::new())
}
fn textbox_release_focus(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    args: mlua::MultiValue,
) -> mlua::Result<mlua::MultiValue> {
    if class(ctx, id) != "TextBox" {
        return Err(err("ReleaseFocus requires TextBox"));
    }
    let args: Vec<mlua::Value> = args.into_iter().collect();
    let submitted = match args.as_slice() {
        [] | [mlua::Value::Nil] => false,
        [mlua::Value::Boolean(b)] => *b,
        _ => return Err(err("ReleaseFocus expects an optional boolean")),
    };
    release_textbox_focus(lua, ctx, id, submitted)?;
    Ok(mlua::MultiValue::new())
}
fn textbox_is_focused(
    _lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    args: mlua::MultiValue,
) -> mlua::Result<mlua::MultiValue> {
    if class(ctx, id) != "TextBox" {
        return Err(err("IsFocused requires TextBox"));
    }
    if !args.is_empty() {
        return Err(err("IsFocused takes no arguments"));
    }
    let focused = if ctx.borrow().focused_textbox.as_deref() == Some(id) {
        if textbox_is_focusable(ctx, id) {
            true
        } else {
            release_textbox_focus(_lua, ctx, id, false)?;
            false
        }
    } else {
        false
    };
    Ok(mlua::MultiValue::from_vec(vec![mlua::Value::Boolean(
        focused,
    )]))
}
fn textbox_value(ctx: &WorldRef, id: &str, key: &str) -> Option<i32> {
    if class(ctx, id) != "TextBox" {
        return None;
    }
    if ctx.borrow().focused_textbox.as_deref() != Some(id) || !textbox_is_focusable(ctx, id) {
        // Only the selection anchor reads -1 on a box nobody is editing: read
        // on a real 0.751 client, 23 Dec 2026, an unfocused TextBox reads
        // CursorPosition 1 (its stored value) and SelectionStart -1, until a
        // script sets it (`box.SelectionStart = 7` then reads 7 there).
        let stored = || {
            let n = super::world::get_property(ctx, id, key).ok()?.as_f64()?;
            Some(n as i32)
        };
        return (key != "CursorPosition").then(|| stored().unwrap_or(-1));
    }
    let world = ctx.borrow();
    Some(if key == "CursorPosition" {
        world.focused_cursor
    } else {
        world.focused_anchor
    })
}
fn cursor_position(lua: &mlua::Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<mlua::Value>> {
    textbox_value(ctx, id, "CursorPosition")
        .map(|v| super::values::from_json(lua, &json!(v)))
        .transpose()
}
fn selection_start(lua: &mlua::Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<mlua::Value>> {
    textbox_value(ctx, id, "SelectionStart")
        .map(|v| super::values::from_json(lua, &json!(v)))
        .transpose()
}
fn set_text_position(
    ctx: &WorldRef,
    id: &str,
    key: &str,
    value: mlua::Value,
    lua: &mlua::Lua,
) -> mlua::Result<bool> {
    if class(ctx, id) != "TextBox" || ctx.borrow().focused_textbox.as_deref() != Some(id) {
        return Ok(false);
    }
    let json = super::values::to_json(lua, &value)?;
    let number = json
        .as_i64()
        .ok_or_else(|| err(format!("{key} must be an integer")))?;
    if key == "CursorPosition" && !(1..=4097).contains(&number) {
        return Err(err("CursorPosition must be in 1..4097"));
    }
    if key == "SelectionStart" && number != -1 && !(1..=4097).contains(&number) {
        return Err(err("SelectionStart must be -1 or in 1..4097"));
    }
    let mut world = ctx.borrow_mut();
    if key == "CursorPosition" {
        world.focused_cursor = number as i32
    } else {
        world.focused_anchor = number as i32
    };
    world.focused_editor_revision = world.focused_editor_revision.saturating_add(1);
    Ok(true)
}
fn set_cursor_position(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    value: mlua::Value,
) -> mlua::Result<bool> {
    set_text_position(ctx, id, "CursorPosition", value, lua)
}
fn set_selection_start(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    value: mlua::Value,
) -> mlua::Result<bool> {
    set_text_position(ctx, id, "SelectionStart", value, lua)
}
fn readonly_absolute(_: &mlua::Lua, _: &WorldRef, _: &str, _: mlua::Value) -> mlua::Result<bool> {
    Err(err("absolute GUI layout properties are read-only"))
}
fn set_canvas_position(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    value: mlua::Value,
) -> mlua::Result<bool> {
    if !class_is(ctx, id, "ScrollingFrame") {
        return Ok(false);
    }
    let json = super::values::to_json(lua, &value)?;
    vector2(&json).ok_or_else(|| err("CanvasPosition requires Vector2"))?;
    // A NaN component scrolls to 0 and an infinite one to the edge it points
    // at, without error (real 0.751 client, 24 Dec 2026, probe nan7:
    // CanvasPosition = Vector2.new(0/0, 0) reads back 0, 0).
    let axis = |i: usize| {
        json["$vector2"]
            .get(i)
            .and_then(number_or_inf)
            .unwrap_or(0.)
    };
    let requested = [axis(0), axis(1)];
    let before = ctx.borrow().nodes.contains_key(id).then(|| prop(ctx, id, "CanvasPosition", Json::Null));
    let disp = DisplayInfo::from_world(&ctx.borrow());
    // Measured like AbsoluteCanvasSize: a frame in a ScreenGui kept in
    // ReplicatedStorage clamps against its canvas too.
    let (b, canvas) = read_pass(ctx, id, |scratch| -> Result<(Box2, [f64; 2]), String> {
        let b = box_for_scratch(ctx, id, disp, scratch, None, 0)?;
        if b.scale <= 0. {
            return Ok((b, [0., 0.]));
        }
        let shared = shared_id_for(ctx, id);
        let canvas = scroll_canvas_extent_scratch(ctx, id, &shared, b, scratch);
        Ok((b, canvas))
    })
    .map_err(err)?;
    // Roblox (checked, real 0.751, 23 Dec 2026): the write is kept on a frame
    // that does not scroll (ScrollingEnabled false) and, as asked, on one that
    // is not laid out at all (unparented): both read back 0, 100.
    if b.scale <= 0. {
        ctx.borrow_mut()
            .nodes
            .data_mut(id)
            .ok_or_else(|| err("scroll target disappeared"))?
            .local_overrides
            .insert("CanvasPosition".into(), json!({"$vector2":requested.map(super::values::json_number_tagged)}));
        canvas_position_written(lua, ctx, id, before)?;
        return Ok(true);
    }
    let axes = {
        let world = ctx.borrow();
        read_prop_parsed(&world, id, "ScrollingDirection", |v| Some(scrolling_axes(v)))
            .unwrap_or((true, true))
    };
    let bar = read_f64(ctx, id, "ScrollBarThickness", 12.).max(0.) * b.scale;
    let mut window = [b.w, b.h];
    let (mut horizontal, mut vertical) = (false, false);
    for _ in 0..4 {
        window = [
            (b.w - if vertical { bar } else { 0. }).max(0.),
            (b.h - if horizontal { bar } else { 0. }).max(0.),
        ];
        let h = axes.0 && canvas[0] > window[0];
        let v = axes.1 && canvas[1] > window[1];
        if h == horizontal && v == vertical {
            break;
        }
        horizontal = h;
        vertical = v;
    }
    let x = if horizontal { requested[0].clamp(0., furthest_scroll(canvas[0], window[0], b.scale)) } else { 0. };
    let y = if vertical { requested[1].clamp(0., furthest_scroll(canvas[1], window[1], b.scale)) } else { 0. };
    ctx.borrow_mut()
        .nodes
        .data_mut(id)
        .ok_or_else(|| err("scroll target disappeared"))?
        .local_overrides
        .insert("CanvasPosition".into(), json!({"$vector2":[x,y]}));
    canvas_position_written(lua, ctx, id, before)?;
    Ok(true)
}

/// A script wrote CanvasPosition: its Changed and property signal fire when
/// the frame scrolled (real 0.751 client, 26 Dec 2026, probe abs1 K07:
/// `CanvasPosition = Vector2.new(0, 200)` fires at the write).
fn canvas_position_written(lua: &mlua::Lua, ctx: &WorldRef, id: &str, before: Option<Json>) -> mlua::Result<()> {
    let after = prop(ctx, id, "CanvasPosition", Json::Null);
    if before.as_ref().is_some_and(|before| *before == after) {
        return Ok(());
    }
    world::emit_property_changed(lua, ctx, id, "CanvasPosition")
}

#[cfg(test)]
fn display(ctx: &WorldRef) -> Json {
    // Headless sessions have no renderer; fall back to a 1920x1080 viewport so
    // absolute UI geometry stays meaningful instead of collapsing to zero.
    match ctx.borrow().snapshot.get("display") {
        Some(value) => value.clone(),
        None => json!({
            "size":[1920.0,1080.0],
            "device_insets":[0,0,0,0],
            "core_insets":[0,0,0,0]
        }),
    }
}
fn absolute_box(ctx: &WorldRef, id: &str) -> Box2 {
    // Layout can be unresolvable before a ScreenGui is parented (the engine
    // reports zero rather than throwing), so fall back to an empty box.
    let disp = DisplayInfo::from_world(&ctx.borrow());
    let mode = layout_cache_mode();
    // A read makes the engine finish its pending layout first, whether or
    // not the box asked for is already known here.
    layout_memory::pass(ctx, false);
    // What an earlier pass left for this object, whichever object that pass
    // was for (see `kept`): scripts read AbsoluteSize of many siblings in a
    // row, and each read used to lay out the shared parent's list again
    // (Adopt Me's loader spent a third of its time there).
    let left = if mode == LayoutCache::Off { None } else { kept::box_of(ctx, id) };
    let cached = left.and_then(|(_, b)| b);
    let size = disp.size;
    let rooted = match left {
        Some((rooted, _)) => {
            if mode == LayoutCache::Check && rooted != gui_tree_is_rooted(ctx, id) {
                cache_differs(ctx, id, &format!("rooted {rooted}"), &format!("rooted {}", !rooted));
            }
            rooted
        }
        None => gui_tree_is_rooted(ctx, id),
    };
    if !rooted {
        // A ScreenGui that left the DataModel reads its box on screen still.
        if let Some([x, y, w, h]) = left_layer_box(ctx, id) {
            return Box2 { x, y, w, h, scale: 1., ..Box2::default() };
        }
        if let Some([w, h]) = unrooted_layer_size(ctx, id) {
            return Box2 { w, h, scale: 1., ..Box2::default() };
        }
    }
    let computed = match cached {
        Some(b) if mode == LayoutCache::On => Ok(b),
        _ => {
            let computed =
                quiet_read_pass(ctx, id, |scratch| box_for_scratch(ctx, id, disp, scratch, None, 0));
            // `LayoutCache::Check`: the box left for it is the one a pass
            // for it finds.
            if let (Some(left), Ok(found)) = (cached, &computed) {
                let (left, found) = (format!("{left:?}"), format!("{found:?}"));
                if left != found {
                    cache_differs(ctx, id, &left, &found);
                }
            }
            computed
        }
    };
    computed
        .ok()
        .unwrap_or_else(|| detached_box(ctx, id, size.unwrap_or([0., 0.]), 0))
}

/// The size of a LayerCollector outside the DataModel, which no layout pass
/// reaches: a fresh, unparented ScreenGui, GuiMain or AdGui reads 800x600 in
/// a 1000x600 window (the engine's own layer size, not the screen), a
/// SurfaceGui its CanvasSize (800x600 by default) and a BillboardGui 0, 0
/// (read on a real 0.751 client, 23 Dec 2026). `None` for any other class.
fn unrooted_layer_size(ctx: &WorldRef, id: &str) -> Option<[f64; 2]> {
    if !world::is_a(ctx, id, "LayerCollector") {
        return None;
    }
    if world::is_a(ctx, id, "BillboardGui") {
        return Some([0., 0.]);
    }
    if world::is_a(ctx, id, "SurfaceGui") {
        if let Some(size) = world::get_property(ctx, id, "CanvasSize").ok().as_ref().and_then(vector2) {
            return Some(size);
        }
    }
    Some(UNROOTED_LAYER_SIZE)
}

/// A LayerCollector's size before any layout pass sizes it (see
/// `unrooted_layer_size`).
const UNROOTED_LAYER_SIZE: [f64; 2] = [800., 600.];

/// The canvas a SurfaceGui or AdGui in the DataModel lays out on (read on a
/// real 0.751 client, 23 Dec 2026). In PixelsPerStud mode it is the face of
/// its part, the Adornee else the BasePart it sits in (wherever that part
/// is, ReplicatedStorage or nowhere too), times PixelsPerStud: Front and Back
/// are X by Y, Left and Right Z by Y, Top and Bottom Z by X (a 10x6x2 part at
/// 50 reads 500x300, 100x300 and 100x500), each side at least 0.05 studs (a
/// 0.001 stud part reads 2.5x2.5); PixelsPerStud is 1 to 10000 (see
/// `set_pixels_per_stud`). With no part (or an Adornee that is not a BasePart) it is
/// 800x600 whatever the CanvasSize. An AdGui is always 50 pixels a stud
/// (800x450 on a 16x9 part). FixedSize is the CanvasSize (800x600 unless set).
fn surface_canvas_size(ctx: &WorldRef, id: &str) -> [f64; 2] {
    let pixels_per_stud = if class_is(ctx, id, "AdGui") {
        Some(AD_GUI_PIXELS_PER_STUD)
    } else if read_enum(ctx, id, "SizingMode", 0) == 1 {
        Some(read_f64(ctx, id, "PixelsPerStud", 50.)).filter(|pps| pps.is_finite())
    } else {
        None
    };
    if let Some(pps) = pixels_per_stud {
        let pps = pps.clamp(MIN_PIXELS_PER_STUD, MAX_PIXELS_PER_STUD);
        let Some([x, y, z]) = surface_part_size(ctx, id) else {
            return UNROOTED_LAYER_SIZE;
        };
        // Enum.NormalId: Right 0, Top 1, Back 2, Left 3, Bottom 4, Front 5.
        let [w, h] = match read_enum(ctx, id, "Face", 5) {
            0 | 3 => [z, y],
            1 | 4 => [z, x],
            _ => [x, y],
        };
        return [w.max(MIN_SURFACE_STUDS) * pps, h.max(MIN_SURFACE_STUDS) * pps];
    }
    world::get_property(ctx, id, "CanvasSize")
        .ok()
        .as_ref()
        .and_then(vector2)
        .filter(|[w, h]| w.is_finite() && h.is_finite())
        .unwrap_or(UNROOTED_LAYER_SIZE)
}

const AD_GUI_PIXELS_PER_STUD: f64 = 50.;
const MIN_SURFACE_STUDS: f64 = 0.05;
const MIN_PIXELS_PER_STUD: f64 = 1.;
const MAX_PIXELS_PER_STUD: f64 = 10_000.;

/// SurfaceGui.PixelsPerStud keeps to 1..=10000: 0, -10, 0.5, 0.01 and
/// -math.huge all read back 1 (and lay a 10x6 face out 10x6), 1.5 stays 1.5,
/// math.huge reads 10000 and NaN stays NaN (real 0.751 client, 23 Dec 2026).
fn set_pixels_per_stud(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    value: mlua::Value,
) -> mlua::Result<bool> {
    if !class_is(ctx, id, "SurfaceGui") {
        return Ok(false);
    }
    let requested = match value {
        mlua::Value::Integer(n) => n as f64,
        mlua::Value::Number(n) => n,
        _ => return Ok(false),
    };
    // Comparisons, not `clamp`: NaN passes through as it does on Roblox.
    let pps = if requested < MIN_PIXELS_PER_STUD {
        MIN_PIXELS_PER_STUD
    } else if requested > MAX_PIXELS_PER_STUD {
        MAX_PIXELS_PER_STUD
    } else {
        requested
    };
    // Through the value encoder: a bare `json!` turns NaN into null.
    let value = super::values::to_json(lua, &mlua::Value::Number(pps))?;
    world::set_property(lua, ctx, id, "PixelsPerStud", value)?;
    Ok(true)
}

/// The size of the part a SurfaceGui or AdGui draws on: its Adornee when one
/// is set (none when that is not a BasePart: a Model Adornee on a part reads
/// 800x600), else its parent when that is a BasePart.
fn surface_part_size(ctx: &WorldRef, id: &str) -> Option<[f64; 3]> {
    let part = surface_part(ctx, id).filter(|part| world::is_a(ctx, part, "BasePart"))?;
    let size = world::get_property(ctx, &part, "Size").ok()?;
    let a = size.get("$vector3")?.as_array()?;
    let [x, y, z] = [a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?];
    [x, y, z].iter().all(|v| v.is_finite()).then_some([x, y, z])
}
/// Where a SurfaceGui or AdGui looks for its part: its Adornee when one is
/// set, else its parent.
fn surface_part(ctx: &WorldRef, id: &str) -> Option<String> {
    world::get_property(ctx, id, "Adornee")
        .ok()
        .and_then(|v| v.get("$ref").and_then(Json::as_str).map(str::to_owned))
        .or_else(|| parent(ctx, id))
}
pub(super) fn query_size(ctx: &WorldRef, id: &str) -> Option<[f64; 2]> {
    if !world::is_a(ctx, id, "GuiBase2d") {
        return None;
    }
    let b = absolute_box(ctx, id);
    Some([b.w, b.h])
}
fn absolute_value(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
) -> mlua::Result<Option<mlua::Value>> {
    // TextChatService's configurations are not GUI objects: they hold what
    // the chat UI wrote as it laid out (see `chat_config_box`).
    let placed = if world::is_a(ctx, id, "TextChatConfigurations") {
        if !matches!(key, "AbsoluteSize" | "AbsolutePosition") || class_is(ctx, id, "BubbleChatConfiguration") {
            return Ok(None);
        }
        let display = DisplayInfo::from_world(&ctx.borrow());
        let b = chat_config_box(ctx, id, display);
        let origin = screen_corner(ctx, id);
        Placed::of(b, origin)
    } else {
        // The engine lays the tree out before it answers (see `layout_events`).
        if world::is_a(ctx, id, "GuiBase2d") {
            layout_events::read(lua, ctx, id, || placed_box(ctx, id))
        } else {
            placed_box(ctx, id)
        }
    };
    match key {
        "AbsoluteSize" => display_vector(lua, placed.size[0], placed.size[1]).map(Some),
        "AbsolutePosition" => display_vector(lua, placed.position[0], placed.position[1]).map(Some),
        "AbsoluteRotation" => super::values::from_json(lua, &json!(placed.rotation)).map(Some),
        _ => Ok(None),
    }
}

/// A GUI object's AbsolutePosition, AbsoluteSize and AbsoluteRotation as a
/// script reads them, and where the screen's corner is in the coordinates
/// the position counts from (see `screen_corner`).
#[derive(Clone, Copy, Debug)]
struct Placed {
    position: [f64; 2],
    size: [f64; 2],
    rotation: f64,
    corner: [f64; 2],
}

impl Placed {
    /// A child of a rotated object sits where the rotation takes its middle,
    /// upright: in a 100x50 frame at 10, 20 turned 30 degrees, a 50x25 child
    /// at 5, 5 reads AbsolutePosition 21.4295, 16.0048 and AbsoluteRotation
    /// 30 (real 0.751 client, 26 Dec 2026, probe abs1 G10).
    fn of(b: Box2, corner: [f64; 2]) -> Self {
        let shown = b.screen();
        Placed {
            position: [
                corner_from_centre(shown.x, b.w, corner[0]),
                corner_from_centre(shown.y, b.h, corner[1]),
            ],
            size: [b.w, b.h],
            rotation: b.rotation,
            corner,
        }
    }
}

/// `Placed` for the GuiBase2d `id`, laid out as a script read lays it out.
fn placed_box(ctx: &WorldRef, id: &str) -> Placed {
    let b = absolute_box(ctx, id);
    Placed::of(b, screen_corner(ctx, id))
}
/// Where the screen's corner is in the coordinates `id` is laid out in: 0,
/// -58 under a ScreenGui in a window with a 58 pixel topbar, 0, 0 on any
/// other layer and outside the DataModel.
fn screen_corner(ctx: &WorldRef, id: &str) -> [f64; 2] {
    if !gui_tree_is_rooted(ctx, id) {
        return [0., 0.];
    }
    let display = DisplayInfo::from_world(&ctx.borrow());
    unplaced_origin(ctx, id, display)
}

/// Where a box that starts `at` and is `extent` long reads its corner. A
/// client keeps a box by its middle, in single precision and counted from
/// the screen's corner (`origin` in the coordinates of `at`), and takes half
/// the size off again (see `round_huge_box`). On a screen with a 58 pixel
/// topbar a 340.2 wide item at x 100 reads 99.9999847, a 498 tall one at y
/// 91.8 reads 91.7999878 and a 34.86 tall one at y 199.74 reads 199.73999,
/// being 257.74 down the screen, where single precision is coarser (real
/// 0.751 client, 24 Dec 2026, probes gui14 and gui15).
fn corner_from_centre(at: f64, extent: f64, origin: f64) -> f64 {
    if !at.is_finite() || !extent.is_finite() {
        return at;
    }
    let half = extent as f32 * 0.5;
    let middle = (at - origin) as f32 + half;
    if !middle.is_finite() {
        return at;
    }
    f64::from(middle - half) + origin
}

/// The rectangle the in-experience chat (ExpChat, a CoreScript) lays a
/// TextChatService configuration's part out in, as it writes the config's
/// AbsoluteSize and AbsolutePosition. Its frame takes {0.4 x WidthScale} of
/// the CoreGui's width (at most 475) and {0.25 x HeightScale} of its height,
/// 8 px in from the left and 4 down when aligned Top Left; in it stack the
/// channel tabs (40 tall) and the window (at most 475x275) when it is
/// enabled, with an 8 px border between, then the input bar (37 tall, 8 px
/// in on each side).
/// In a 1000x600 window (CoreGui 1000x542) real 0.751 reads the tabs 400x40
/// at 8, 4, the window 400 by 135.5 at 8, 52 and the bar 384x37 at 16, 187.5
/// (Work at a Pizza Place), or without the tabs the window at 8, 12 and the
/// bar at 16, 147.5; Center alignment drops the frame 36 px above the middle
/// (23 Dec 2026). A config that is not shown reads 0, 0, as on a real client.
fn chat_config_box(ctx: &WorldRef, id: &str, display: DisplayInfo) -> Box2 {
    const MARGIN_X: f64 = 8.;
    const MARGIN_Y: f64 = 4.;
    const BORDER: f64 = 8.;
    const TABS_HEIGHT: f64 = 40.;
    const BAR_HEIGHT: f64 = 37.;
    const BAR_INSET: f64 = 8.;
    const MAX_WIDTH: f64 = 475.;
    const MAX_WINDOW_HEIGHT: f64 = 275.;
    // ExpChat reads GuiService:GetGuiInset() when it loads, before the
    // topbar is sized: the 36 px of the old topbar.
    const LOAD_TIME_INSET: f64 = 36.;
    let none = Box2::default();
    let Some(service) = parent(ctx, id).filter(|p| class_is(ctx, p, "TextChatService")) else {
        return none;
    };
    // Only TextChatService chat draws this UI (LegacyChatService draws the
    // old Lua chat, which writes nothing here).
    let legacy = match world::stored_property(ctx, &service, "ChatVersion") {
        Some(value) => {
            let n = value.as_i64().or_else(|| value.pointer("/$enum/value").and_then(Json::as_i64));
            n == Some(0)
        }
        None => false,
    };
    if legacy {
        return none;
    }
    let config = |class: &str| {
        world::children(ctx, &service).into_iter().find(|child| class_is(ctx, child, class))
    };
    let window = config("ChatWindowConfiguration");
    let (width_scale, height_scale, horizontal, vertical, window_on) = match &window {
        Some(w) => (
            read_f64(ctx, w, "WidthScale", 1.).max(0.),
            read_f64(ctx, w, "HeightScale", 1.).max(0.),
            read_enum(ctx, w, "HorizontalAlignment", 1),
            read_enum(ctx, w, "VerticalAlignment", 1),
            read_bool(ctx, w, "Enabled", true),
        ),
        None => (1., 1., 1, 1, true),
    };
    let bar_on = config("ChatInputBarConfiguration").is_none_or(|b| read_bool(ctx, &b, "Enabled", true));
    let [w, h] = display.size.unwrap_or([0., 0.]);
    let insets = display.core_insets;
    let area = [(w - insets[0] - insets[2]).max(0.), (h - insets[1] - insets[3]).max(0.)];
    let frame_w = (0.4 * width_scale * area[0]).min(MAX_WIDTH);
    let frame_h = 0.25 * height_scale * area[1];
    // Enum.HorizontalAlignment: Center 0, Left 1, Right 2; VerticalAlignment:
    // Center 0, Top 1, Bottom 2.
    let x = match horizontal {
        0 => (area[0] - frame_w) * 0.5,
        2 => area[0] - MARGIN_X - frame_w,
        _ => MARGIN_X,
    };
    let mut y = match vertical {
        0 => (area[1] - frame_h) * 0.5 - LOAD_TIME_INSET,
        2 => area[1] - MARGIN_Y - frame_h,
        _ => MARGIN_Y,
    };
    let rect = |x: f64, y: f64, w: f64, h: f64| Box2 { x, y, w, h, scale: 1., ..Box2::default() };
    // The channel tabs top the window. They show when ChannelTabsConfiguration
    // is enabled or the universe has a chat context: on 23 Dec 2026 real 0.751
    // showed them with Enabled false in Brookhaven and in four of five
    // sessions of Work at a Pizza Place (HasAllocatedUniverseChatContext
    // ("global") true); one early Pizza session had none. Rove reports
    // PlatformIntegratedChat Enabled, so it lays them out as most real
    // sessions do.
    let tabs = window_on.then(|| rect(x, y, frame_w, TABS_HEIGHT));
    if tabs.is_some() {
        y += TABS_HEIGHT;
    }
    y += BORDER;
    let window_box = window_on.then(|| rect(x, y, frame_w, frame_h.min(MAX_WINDOW_HEIGHT)));
    if let Some(b) = window_box {
        y += b.h;
    }
    let bar = bar_on.then(|| rect(x + BAR_INSET, y, (frame_w - 2. * BAR_INSET).max(0.), BAR_HEIGHT));
    match ctx.borrow().nodes.class_name(id) {
        Some("ChatWindowConfiguration") => window_box,
        Some("ChatInputBarConfiguration") => bar,
        Some("ChannelTabsConfiguration") => tabs,
        _ => None,
    }
    .unwrap_or(none)
}
fn absolute_size(lua: &mlua::Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<mlua::Value>> {
    absolute_value(lua, ctx, id, "AbsoluteSize")
}
fn absolute_position(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
) -> mlua::Result<Option<mlua::Value>> {
    absolute_value(lua, ctx, id, "AbsolutePosition")
}
fn absolute_rotation(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
) -> mlua::Result<Option<mlua::Value>> {
    absolute_value(lua, ctx, id, "AbsoluteRotation")
}
/// A Vector2 for a script. Through tagged numbers: a bare `json!` turns an
/// infinite size or a NaN content size into null.
fn display_vector(lua: &mlua::Lua, x: f64, y: f64) -> mlua::Result<mlua::Value> {
    let number = super::values::json_number_tagged;
    super::values::from_json(lua, &json!({"$vector2":[number(x), number(y)]}))
}
fn absolute_canvas_size(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
) -> mlua::Result<Option<mlua::Value>> {
    if !class_is(ctx, id, "ScrollingFrame") {
        return Ok(None);
    }
    let canvas = layout_events::read(lua, ctx, id, || canvas_size_value(ctx, id)).map_err(err)?;
    display_vector(lua, canvas[0], canvas[1]).map(Some)
}

/// AbsoluteCanvasSize of the ScrollingFrame `id`, as a script reads it.
fn canvas_size_value(ctx: &WorldRef, id: &str) -> Result<[f64; 2], String> {
    // Roblox (checked): a ScrollingFrame with no parent measures 0, 0.
    if parent(ctx, id).is_none() {
        return Ok([0., 0.]);
    }
    let disp = DisplayInfo::from_world(&ctx.borrow());
    read_pass(ctx, id, |scratch| -> Result<[f64; 2], String> {
        // Roblox (checked): measured like AbsoluteSize even when the frame
        // isn't on screen (inside an unparented Frame, or a ScreenGui in
        // ReplicatedStorage), never an error.
        let measured = scratch.measure_detached;
        let box_ = box_for_scratch(ctx, id, disp, scratch, None, 0)
            .ok()
            .filter(|b| measured || b.attached || b.w != 0. || b.h != 0.)
            .unwrap_or_else(|| detached_box(ctx, id, disp.size.unwrap_or([0., 0.]), 0));
        let shared = shared_id_for(ctx, id);
        let frame = box_.normalized();
        // The canvas is never smaller than the frame: CanvasSize 0, 0 in a
        // 100x50 frame reads 100, 50, and 200x30 reads 200, 50 (real 0.751
        // client, 23 Dec 2026).
        let mut canvas = scroll_canvas_scratch(ctx, id, &shared, frame, scratch);
        // A canvas that sizes itself ends where what it holds does, which a
        // client keeps in single precision and counts from the screen's
        // corner: in a frame 100 down the screen, items that end 240.74
        // below its top read a canvas of 240.73999 (real 0.751 client, 24
        // Dec 2026, probe gui14).
        let automatic = read_enum(ctx, id, "AutomaticCanvasSize", 0);
        if automatic != 0 {
            let origin = screen_corner(ctx, id);
            for axis in 0..2 {
                let start = if axis == 0 { frame.x } else { frame.y } - origin[axis];
                let end = (start + canvas[axis]) as f32;
                if automatic & (1 << axis) != 0 && start.is_finite() && end.is_finite() {
                    canvas[axis] = f64::from(end) - f64::from(start as f32);
                }
            }
        }
        Ok(canvas)
    })
}
fn absolute_window_size(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
) -> mlua::Result<Option<mlua::Value>> {
    if !class_is(ctx, id, "ScrollingFrame") {
        return Ok(None);
    }
    let window = layout_events::read(lua, ctx, id, || window_size_value(ctx, id)).map_err(err)?;
    display_vector(lua, window[0], window[1]).map(Some)
}

/// AbsoluteWindowSize of the ScrollingFrame `id`, as a script reads it.
fn window_size_value(ctx: &WorldRef, id: &str) -> Result<[f64; 2], String> {
    if parent(ctx, id).is_none() {
        return Ok([0., 0.]);
    }
    let disp = DisplayInfo::from_world(&ctx.borrow());
    let (box_, canvas) = read_pass(ctx, id, |scratch| -> Result<(Box2, [f64; 2]), String> {
        // Roblox (checked): measured like AbsoluteSize even when the frame
        // isn't on screen (inside an unparented Frame, or a ScreenGui in
        // ReplicatedStorage), never an error.
        let measured = scratch.measure_detached;
        let box_ = box_for_scratch(ctx, id, disp, scratch, None, 0)
            .ok()
            .filter(|b| measured || b.attached || b.w != 0. || b.h != 0.)
            .unwrap_or_else(|| detached_box(ctx, id, disp.size.unwrap_or([0., 0.]), 0));
        let shared = shared_id_for(ctx, id);
        let box_ = box_.normalized();
        let canvas = scroll_canvas_extent_scratch(ctx, id, &shared, box_, scratch);
        Ok((box_, canvas))
    })?;
    let axes = {
        let world = ctx.borrow();
        read_prop_parsed(&world, id, "ScrollingDirection", |v| Some(scrolling_axes(v)))
            .unwrap_or((true, true))
    };
    // Roblox (checked): each scrolling axis gives up the bar's thickness plus
    // the frame's border (BorderSizePixel 1, bar 12: a 100x50 frame showing
    // both bars reads 87x37; bar 0 still reads 99x49).
    // Under a UIScale the bar and border scale with the frame: a 100x100
    // frame with bar 20 at Scale 3 reads 237, 237 (300 less 21 x 3) on a real
    // 0.751 client (24 Dec 2026, probe gui2).
    let bar = (read_f64(ctx, id, "ScrollBarThickness", 12.).max(0.)
        + read_f64(ctx, id, "BorderSizePixel", 1.).max(0.))
        * if box_.scale.is_finite() && box_.scale > 0. { box_.scale } else { 1. };
    let [can_x, can_y] = scroll_bars_shown(axes, canvas, [box_.w, box_.h], bar);
    // What is left can go below zero; it reads as its size (a 0x0 frame
    // with CanvasSize 0, 1 and bar 5 shows both bars and reads 5, 5).
    Ok([
        (box_.w - if can_y { bar } else { 0. }).abs(),
        (box_.h - if can_x { bar } else { 0. }).abs(),
    ])
}

/// Which scroll bars a ScrollingFrame of `size` shows for its canvas: the
/// vertical one when the canvas is taller, then the horizontal one when the
/// canvas is wider than what the vertical bar leaves, and the vertical one
/// again if that horizontal bar now leaves the canvas taller than the rest.
fn scroll_bars_shown(axes: (bool, bool), canvas: [f64; 2], size: [f64; 2], bar: f64) -> [bool; 2] {
    let mut y = axes.1 && canvas[1] > size[1];
    let x = axes.0 && canvas[0] > size[0] - if y { bar } else { 0. };
    if x && !y {
        y = axes.1 && canvas[1] > size[1] - bar;
    }
    [x, y]
}
fn canvas_position(lua: &mlua::Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<mlua::Value>> {
    if !class_is(ctx, id, "ScrollingFrame") {
        return Ok(None);
    }
    let pos = layout_events::read(lua, ctx, id, || clamped_canvas_position(ctx, id).1);
    display_vector(lua, pos[0], pos[1]).map(Some)
}

/// CanvasPosition of the ScrollingFrame `id` before and after its layout
/// keeps it inside the canvas (which a script read does too).
fn clamped_canvas_position(ctx: &WorldRef, id: &str) -> ([f64; 2], [f64; 2]) {
    let before = read_vec2(ctx, id, "CanvasPosition").unwrap_or([0.; 2]);
    // A frame at the top left is inside any canvas: nothing to lay out (a
    // watched ScrollingFrame is checked at every change to its tree).
    if before == [0., 0.] {
        return (before, before);
    }
    let _ = scroll_by(ctx, id, [0., 0.]);
    (before, read_vec2(ctx, id, "CanvasPosition").unwrap_or([0.; 2]))
}
fn absolute_content_size(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
) -> mlua::Result<Option<mlua::Value>> {
    let cls = ctx
        .borrow()
        .nodes
        .class_name(id)
        .map(str::to_owned)
        .unwrap_or_default();
    if !matches!(
        cls.as_str(),
        "UIListLayout" | "UIGridLayout" | "UIPageLayout" | "UITableLayout"
    ) {
        return Ok(None);
    }
    let [width, height] = layout_events::read(lua, ctx, id, || content_size_value(ctx, id, &cls)).map_err(err)?;
    display_vector(lua, width, height).map(Some)
}

/// AbsoluteContentSize of the layout `id` (of class `cls`), as a script
/// reads it.
fn content_size_value(ctx: &WorldRef, id: &str, cls: &str) -> Result<[f64; 2], String> {
    let is_page = cls == "UIPageLayout";
    // Roblox (checked): a layout with no parent lays out nothing.
    let Some(container) = parent(ctx, id) else {
        return Ok([0., 0.]);
    };
    let disp = DisplayInfo::from_world(&ctx.borrow());
    let (width, height) = read_pass(ctx, id, |scratch| -> Result<(f64, f64), String> {
        let area = box_for_scratch(ctx, &container, disp, scratch, None, 0)?.normalized();
        let container_shared = shared_id_for(ctx, &container);
        ensure_modifiers(ctx, &container, &container_shared, scratch);
        let (range, arranges) = {
            let mods = scratch.modifiers.get(container_shared.as_ref()).unwrap();
            (mods.gui_children_range, mods.arranged_by(id))
        };
        if !arranges {
            // Another layout came first (see `NodeModifiers::arranges`).
            if !is_page {
                return Ok((0., 0.));
            }
            let content = padded_container_area(ctx, &container, &container_shared, area, scratch);
            return Ok(if read_enum(ctx, id, "FillDirection", 0) == 0 {
                (0., content.h)
            } else {
                (content.w, 0.)
            });
        }
        if is_page {
            let mut min_x = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            let mut any = false;
            for idx in range.0..range.1 {
                let child = Arc::clone(&scratch.gui_children_arena[idx as usize]);
                if !ensure_gui_props(ctx, &child, &child, scratch).visible {
                    continue;
                }
                let b = box_for_scratch(ctx, &child, disp, scratch, None, 0)?;
                min_x = min_x.min(b.x - area.x);
                max_x = max_x.max(b.x - area.x + b.w);
                min_y = min_y.min(b.y - area.y);
                max_y = max_y.max(b.y - area.y + b.h);
                any = true;
            }
            let content = padded_container_area(ctx, &container, &container_shared, area, scratch);
            if !any {
                // No pages: nothing along them and the container's content
                // extent across. In a 200x120 frame that reads 0, 120
                // (200, 0 when the pages run down), and 0, 113 under a
                // PaddingTop of 7 (real 0.751 client, 24 Dec 2026, probe
                // gui9).
                return Ok(if read_enum(ctx, id, "FillDirection", 0) == 0 {
                    (0., content.h)
                } else {
                    (content.w, 0.)
                });
            }
            let content_bits = area_key_bits(content);
            let pass = scratch.pass;
            if let Some(entry) = scratch.solved_pages.iter().find(|entry| {
                entry.pass == pass
                    && entry.parent_id.as_ref() == container_shared.as_ref()
                    && entry.area_bits == content_bits
            }) {
                return Ok((entry.content[0].max(0.), entry.content[1].max(0.)));
            }
            return Ok(((max_x - min_x).max(0.), (max_y - min_y).max(0.)));
        }
        // The content is what the items and the gaps between them take: it
        // leaves out the container's UIPadding and where the alignment puts
        // the items. 10x20 and 10x30 items in a list with PaddingLeft 10 and
        // PaddingTop 7 read 10, 50, and two 50x20 cells in such a grid 105,
        // 20 (real 0.751 client, 24 Dec 2026, probes gui3 and gui4).
        let content = padded_container_area(ctx, &container, &container_shared, area, scratch);
        let mut width = 0f64;
        let mut height = 0f64;
        let mut items = Vec::new();
        for idx in range.0..range.1 {
            let child = Arc::clone(&scratch.gui_children_arena[idx as usize]);
            if !ensure_gui_props(ctx, &child, &child, scratch).visible {
                continue;
            }
            let b = box_for_scratch(ctx, &child, disp, scratch, None, 0)?;
            width = width.max(b.x - content.x + b.w);
            height = height.max(b.y - content.y + b.h);
            items.push(b);
        }
        let content_bits = area_key_bits(content);
        let solved = |parent: &Arc<str>, bits: &[u64; 5]| {
            parent.as_ref() == container_shared.as_ref() && *bits == content_bits
        };
        let pass = scratch.pass;
        if cls == "UIListLayout" {
            if let Some(entry) = scratch.solved_lists.iter().find(|entry| {
                entry.pass == pass && !entry.measured && solved(&entry.parent_id, &entry.area_bits)
            }) {
                [width, height] = entry.content;
            }
        } else if cls == "UIGridLayout" {
            if let Some(entry) = scratch
                .solved_grids
                .iter()
                .find(|entry| entry.pass == pass && solved(&entry.parent_id, &entry.area_bits))
            {
                [width, height] = if entry.collapsed { [0.; 2] } else { entry.content };
            }
        }
        if !area.no_place && !area.no_measure {
            if cls == "UIListLayout" {
                if let Some(bad) = list_content_size(ctx, id, &items) {
                    return Ok(bad);
                }
            } else if cls == "UIGridLayout" {
                // A NaN CellPadding leaves that way no content size: 0, 45
                // for two 50x20 cells one under the other (real 0.751
                // client, 24 Dec 2026, probe gui2).
                let world = ctx.borrow();
                if let Some((px, py)) = read_prop_parsed(&world, id, "CellPadding", udim2_any) {
                    if px.iter().any(|v| v.is_nan()) {
                        width = 0.;
                    }
                    if py.iter().any(|v| v.is_nan()) {
                        height = 0.;
                    }
                }
            }
        }
        Ok((width, height))
    })?;
    let floor = |v: f64| if v.is_nan() { v } else { v.max(0.) };
    Ok([floor(width), floor(height)])
}

/// AbsoluteContentSize of a UIListLayout that placed nothing (see
/// `apply_list_layout`), `None` for a list in order. Read on a real 0.751
/// client, 24 Dec 2026 (probes gui1 and gui2), for a vertical list: NAN, INF
/// when an item is infinitely tall, and NAN, NAN when an item's height is NaN,
/// an item is infinitely wide or the Padding is NaN.
fn list_content_size(ctx: &WorldRef, layout: &str, items: &[Box2]) -> Option<(f64, f64)> {
    if !items.iter().any(|b| b.no_place) {
        return None;
    }
    let horizontal = read_enum(ctx, layout, "FillDirection", 1) == 0;
    let along = |b: &Box2| if horizontal { b.w } else { b.h };
    let across = |b: &Box2| if horizontal { b.h } else { b.w };
    // An item whose size came out NaN shows the size it had, marked unmeasured.
    let nan_item = items.iter().any(|b| b.no_measure && b.w.is_finite() && b.h.is_finite());
    let endless = items.iter().any(|b| along(b) == f64::INFINITY);
    let tidy_across = items.iter().all(|b| across(b).is_finite());
    let main = if endless && !nan_item && tidy_across { f64::INFINITY } else { f64::NAN };
    Some(if horizontal { (main, f64::NAN) } else { (f64::NAN, main) })
}
/// The UIGridLayout `id` as it is laid out in its container (see
/// `solve_grid_layout`); `None` when it has no container, or another layout
/// came first there (see `NodeModifiers::arranges`).
fn read_solved_grid<R: std::fmt::Debug>(
    ctx: &WorldRef,
    id: &str,
    read: impl Fn(&SolvedGridEntry) -> R,
) -> Result<Option<R>, String> {
    let Some(container) = parent(ctx, id) else { return Ok(None) };
    let disp = DisplayInfo::from_world(&ctx.borrow());
    read_pass(ctx, id, |scratch| {
        let area = box_for_scratch(ctx, &container, disp, scratch, None, 0)?.normalized();
        let shared = shared_id_for(ctx, &container);
        ensure_modifiers(ctx, &container, &shared, scratch);
        if !scratch.modifiers.get(shared.as_ref()).unwrap().arranged_by(id) {
            return Ok(None);
        }
        let content = padded_container_area(ctx, &container, &shared, area, scratch);
        let solved = solve_grid_layout(ctx, &shared, id, content, scratch)?;
        Ok(Some(read(&scratch.solved_grids[solved])))
    })
}

fn absolute_cell_size(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
) -> mlua::Result<Option<mlua::Value>> {
    if !class_is(ctx, id, "UIGridLayout") {
        return Ok(None);
    }
    let cell = layout_events::read(lua, ctx, id, || cell_size_value(ctx, id)).map_err(err)?;
    display_vector(lua, cell[0], cell[1]).map(Some)
}

/// AbsoluteCellSize of the UIGridLayout `id`, as a script reads it.
fn cell_size_value(ctx: &WorldRef, id: &str) -> Result<[f64; 2], String> {
    let cell = read_solved_grid(ctx, id, |grid| if grid.collapsed { [0.; 2] } else { grid.cell })?;
    Ok(match cell {
        Some(cell) => cell,
        // Roblox (checked): with no parent the cells are sized against an
        // empty area.
        None => {
            let disp = DisplayInfo::from_world(&ctx.borrow());
            let area = match parent(ctx, id) {
                Some(container) => {
                    read_pass(ctx, id, |scratch| box_for_scratch(ctx, &container, disp, scratch, None, 0))?
                        .normalized()
                }
                None => Box2 { scale: 1.0, ..Box2::default() },
            };
            grid_cell_and_padding(ctx, id, area)?.0
        }
    })
}

/// The columns and rows a grid has in use (see `solve_grid_layout`).
fn absolute_cell_count(
    lua: &mlua::Lua,
    ctx: &WorldRef,
    id: &str,
) -> mlua::Result<Option<mlua::Value>> {
    if !class_is(ctx, id, "UIGridLayout") {
        return Ok(None);
    }
    let used = layout_events::read(lua, ctx, id, || cell_count_value(ctx, id)).map_err(err)?;
    display_vector(lua, used[0], used[1]).map(Some)
}

/// AbsoluteCellCount of the UIGridLayout `id`, as a script reads it.
fn cell_count_value(ctx: &WorldRef, id: &str) -> Result<[f64; 2], String> {
    let used = read_solved_grid(ctx, id, |grid| if grid.collapsed { [0; 2] } else { grid.used })?
        .unwrap_or([0; 2]);
    Ok([used[0] as f64, used[1] as f64])
}

fn project_players_and_terrain(ctx: &WorldRef, frame: &mut Json) {
    let w = ctx.borrow();
    let local = w.snapshot.get("local_player").and_then(Json::as_str);
    // A flat Workspace may have tens of thousands of children, all but
    // one irrelevant here. Look up the rare class directly.
    let workspace = w.services.get("Workspace");
    frame["terrainUnsupported"] = Json::Bool(w.nodes.class_ids("Terrain").iter().any(|id| {
        w.nodes.is_live(id)
            && workspace
                .is_none_or(|ws| w.nodes.live_parent_str(id).as_deref() == Some(ws.as_str()))
    }));
    let mut players = Vec::new();
    let mut add = |id: &str| {
        if w.nodes.class_name(id) == Some("Player") && w.nodes.is_live(id) {
            let name = header_name_string(ctx, id);
            let display = prop_with(ctx, id, "DisplayName", || Json::String(name.clone()));
            let mut row = Json::Object(serde_json::Map::with_capacity(3));
            row["name"] = Json::String(name);
            row["displayName"] = display;
            row["local"] = Json::Bool(local == Some(id));
            players.push(row);
        }
        players.len() == MAX_PLAYERS
    };
    if let Some(service) = w.services.get("Players").filter(|_| workspace.is_some()) {
        for id in w.children_of(service) {
            if add(&id) {
                break;
            }
        }
    } else {
        // Incomplete snapshots may not have a service entry. Borrow the
        // order, preserving the same receipt-order fallback.
        for id in w.header_order() {
            if add(id) {
                break;
            }
        }
    }
    frame["players"] = Json::Array(players);
}

/// Build the v2 local frame consumed by the existing Rust render projection.
pub fn render(ctx: &WorldRef) -> mlua::Result<Json> {
    render_view(ctx, true)
}

/// The same frame; `parts: false` leaves `parts` empty for a GUI-only view
/// (the app's UI preview), skipping the 3D projection's cost.
pub fn render_view(ctx: &WorldRef, parts: bool) -> mlua::Result<Json> {
    super::styling::refresh(ctx);
    let world = ctx.borrow();
    // With no display update yet, lay out on the same default surface the
    // GUI layer and AbsoluteSize use (1920x1080 desktop with its topbar).
    let disp = DisplayInfo::from_world(&world);
    let viewport = match world.snapshot.get("display") {
        Some(display) => display.get("size").cloned().unwrap_or(json!([0, 0])),
        None => json!(disp.size.unwrap_or([0., 0.])),
    };
    let sequence = world.sequence;
    let text_focus =
        json!({"id":super::input::focused_textbox(ctx),"revision":world.focused_text_revision});
    let text_editor = json!({"revision":world.focused_editor_revision,"cursor":world.focused_cursor.max(1),"anchor":if world.focused_anchor==0{-1}else{world.focused_anchor}});
    drop(world);
    let mut frame = json!({"version":2,"sequence":sequence,"parts":[],"gui":[],"players":[],"viewport":viewport,"skippedParts":0,"skippedGui":0,"meshBounds":0,"terrainUnsupported":false});
    frame["drawings"] = super::drawing::scene(ctx);
    frame["textFocus"] = text_focus;
    frame["textEditor"] = text_editor;
    project_players_and_terrain(ctx, &mut frame);
    if parts {
        project_view(ctx, &mut frame);
        project_parts(ctx, &mut frame);
    }
    // GUI has its own byte budget: a large 3D world must not crowd the
    // screen's GUI out of the frame.
    let mut bytes = 512usize;
    let mut has_video = false;
    with_layout_scratch(|scratch| {
        collect_layers(ctx, &display_roots(ctx), disp, None, scratch);
        // MAX_GUI limits only the render transport, never selection or hit testing.
        if scratch.hits.len() > MAX_GUI {
            let excess = scratch.hits.len() - MAX_GUI;
            scratch.hits.drain(..excess);
            scratch.skipped_gui += excess;
        }
        frame["skippedGui"] = json!(scratch.skipped_gui);
        let has_2d_emitters = ctx.borrow().nodes.class_count(&["ParticleEmitter2D"]) != 0;
        // Reserve bytes for foreground controls first; restore paint order
        // before handing the frame to the renderer.
        for paint_order in (0..scratch.hits.len()).rev() {
            if bytes >= MAX_BYTES {
                increment(&mut frame, "skippedGui");
                continue;
            }
            let hit = &scratch.hits[paint_order];
            let id = hit.id.to_string();
            let cls = class(ctx, &id);
            let b = scratch.boxes[id.as_str()].screen();
            let clip = &hit.clip;
            let name = header_name_string(ctx, &id);
            let text = prop(ctx, &id, "Text", json!(""));
            let button = world::is_a(ctx, &id, "GuiButton");
            let enabled = button && interactable(ctx, &id);
            let mut gui = json!({"id":id,"class":cls,"name":name,"box":[b.x,b.y,b.w,b.h,b.rotation],
                "background":prop(ctx,&id,"BackgroundColor3",json!({"$color3":[1,1,1]})),
                "backgroundTransparency":prop(ctx,&id,"BackgroundTransparency",json!(0)),"z":prop(ctx,&id,"ZIndex",json!(1)),
                "text":text.clone(),"textColor":prop(ctx,&id,"TextColor3",json!({"$color3":[0,0,0]})),
                "textSize":prop(ctx,&id,"TextSize",json!(14)),"textScaled":prop(ctx,&id,"TextScaled",json!(false)),
                "textTransparency":prop(ctx,&id,"TextTransparency",json!(0)),"image":prop(ctx,&id,"Image",json!("")),
                "imageTransparency":prop(ctx,&id,"ImageTransparency",json!(0)),"interactive":cls=="TextBox"||button,
                "pointerTarget":if enabled {id.as_str()} else {""},"textEditable":prop(ctx,&id,"TextEditable",json!(true))});
            if button && !enabled {
                gui["buttonEnabled"] = json!(false);
            }
            if matches!(cls.as_str(), "TextLabel" | "TextButton" | "TextBox") {
                gui["textWrapped"] = prop(ctx, &id, "TextWrapped", json!(false));
                gui["lineHeight"] = prop(ctx, &id, "LineHeight", json!(1));
                gui["textScale"] = json!(b.scale);
                gui["multiLine"] = prop(ctx, &id, "MultiLine", json!(false));
                gui["textTruncate"] = enum_value(&prop(ctx, &id, "TextTruncate", Json::Null))
                    .map(|v| json!(v))
                    .unwrap_or(Json::Null);
                gui["maxVisibleGraphemes"] = prop(ctx, &id, "MaxVisibleGraphemes", json!(-1));
                let stroke_transparency =
                    read_f64(ctx, &id, "TextStrokeTransparency", 1.).clamp(0., 1.);
                if stroke_transparency < 1. {
                    gui["legacyTextStroke"] = json!({"color":prop(ctx,&id,"TextStrokeColor3",Json::Null),"transparency":stroke_transparency});
                }
                for (source, target) in [
                    ("TextXAlignment", "textXAlignment"),
                    ("TextYAlignment", "textYAlignment"),
                    ("TextDirection", "textDirection"),
                ] {
                    let v = prop(ctx, &id, source, Json::Null);
                    if let Some(v) = enum_value(&v) {
                        gui[target] = json!(v);
                    }
                }
                let font = prop(ctx, &id, "FontFace", Json::Null);
                if let Some(face) = font.get("$font") {
                    gui["fontFace"] = measure_font(face);
                } else if !font.is_null() {
                    gui["fontFace"] = font;
                }
                if cls == "TextBox" {
                    gui["placeholderText"] = prop(ctx, &id, "PlaceholderText", json!(""));
                    gui["placeholderColor"] = prop(ctx, &id, "PlaceholderColor3", Json::Null);
                    gui["clearTextOnFocus"] = prop(ctx, &id, "ClearTextOnFocus", json!(true));
                }
                if component(ctx, &id, "UITextSizeConstraint").is_some() {
                    let (min, max) = text_size_constraint_bounds(ctx, &id, false);
                    gui["textSizeConstraint"] = json!([min, max]);
                }
                if read_bool(ctx, &id, "RichText", false) {
                    if let Some((content, runs)) = text.as_str().and_then(rich_text) {
                        gui["contentText"] = json!(content);
                        gui["richRuns"] = runs;
                    } else {
                        gui["richTextUnavailable"] = json!(true);
                    }
                }
            }
            if cls == "VideoFrame" {
                // GuiObject.Transparency, which a client reads as BackgroundTransparency.
                gui["imageTransparency"] = prop(ctx, &id, "BackgroundTransparency", json!(0));
            }
            if cls == "ImageLabel" && !ctx.borrow().animated_frames.is_empty() {
                for child in world::children(ctx, &id) {
                    if let Some(uri) = ctx.borrow().animated_frames.get(&child) {
                        gui["image"] = json!(uri);
                        break;
                    }
                }
            }
            let has_image = (matches!(cls.as_str(), "ImageLabel" | "ImageButton")
                    && ctx.borrow().assets.has_image(&id))
                || !gui["image"].as_str().unwrap_or("").is_empty()
                || (cls == "ImageButton"
                    && ["HoverImage", "PressedImage"].iter().any(|key| {
                        !prop(ctx, &id, key, json!(""))
                            .as_str()
                            .unwrap_or("")
                            .is_empty()
                    }));
            if matches!(cls.as_str(), "ImageLabel" | "ImageButton") && has_image {
                let scale_type = read_enum(ctx, &id, "ScaleType", 0);
                gui["imageMode"] = json!(scale_type);
                gui["imageColor"] = prop(ctx, &id, "ImageColor3", Json::Null);
                gui["imagePixelated"] = json!(read_enum(ctx, &id, "ResampleMode", 0) == 1);
                gui["imageOffset"] = prop(ctx, &id, "ImageRectOffset", Json::Null);
                gui["imageRect"] = prop(ctx, &id, "ImageRectSize", Json::Null);
                if scale_type == 1 {
                    gui["imageSlice"] = prop(ctx, &id, "SliceCenter", Json::Null);
                    gui["imageSliceScale"] = json!(read_f64(ctx, &id, "SliceScale", 1.) * b.scale);
                }
            }
            if cls == "ImageButton" {
                gui["imageHover"] = prop(ctx, &id, "HoverImage", json!(""));
                gui["imagePressed"] = prop(ctx, &id, "PressedImage", json!(""));
                gui["imageButtonEnabled"] = json!(enabled);
                if !gui["imageHover"].as_str().unwrap_or("").is_empty()
                    || !gui["imagePressed"].as_str().unwrap_or("").is_empty()
                {
                    gui["interactive"] = json!(true)
                }
            }
            // What it holds that changes how it looks, in one look at its
            // children: its first UICorner, its UIStrokes, and the first of
            // its UIGradients that is enabled.
            let held = world::children(ctx, &id);
            let (mut corner, mut strokes, mut gradient) = (None, Vec::new(), None);
            for child in &held {
                match ctx.borrow().nodes.class_name(child) {
                    Some("UICorner") if corner.is_none() => corner = Some(child.as_str()),
                    Some("UIStroke") => strokes.push(child.as_str()),
                    Some("UIGradient") if gradient.is_none() && read_bool(ctx, child, "Enabled", true) => {
                        gradient = Some(child.as_str())
                    }
                    _ => {}
                }
            }
            // A `::UICorner` style rule gives the element a corner without a child.
            let styled_corner = || {
                let world = ctx.borrow();
                world.styling.modifier_value(&world, &id, "UICorner", "CornerRadius")
            };
            let radius = match corner {
                Some(corner) => Some(prop(ctx, corner, "CornerRadius", json!({"$udim":[0,8]}))),
                None => styled_corner(),
            };
            if let Some(radius) = radius {
                if let Some(radius) = udim(&radius, b.w.min(b.h), b.scale) {
                    gui["cornerRadius"] = json!(radius.clamp(0., b.w.min(b.h) * 0.5));
                }
            }
            let paints_gradient = matches!(
                cls.as_str(),
                "Frame" | "TextLabel" | "TextButton" | "ImageLabel" | "ImageButton" | "ViewportFrame"
            );
            if let Some(gradient) = gradient.filter(|_| paints_gradient).and_then(|g| gradient_json(ctx, g)) {
                gui["backgroundGradient"] = gradient;
            }
            gui["displayOrder"] = json!(hit.display_order);
            gui["paintOrder"] = json!(paint_order);
            if has_2d_emitters {
                if b.scale != 1. {
                    gui["uiScale"] = json!(b.scale);
                }
                if cls == "CanvasGroup" || scratch.props.get(id.as_str()).is_some_and(|p| p.clips_descendants) {
                    gui["clipsDescendants"] = json!(true);
                }
            }
            if let Some([l, t, r, bottom]) = clip.rect {
                let (w, h) = ((r - l).max(0.), (bottom - t).max(0.));
                gui["clip"] = json!([l, t, w, h]);
                if let Some(group) = clip.group.as_deref() {
                    let bounds = Box2 { x: l, y: t, w, h, ..Box2::default() };
                    gui["clipPolygon"] = json!(&*mask_polygon(bounds, Some(group)));
                }
            } else if let Some(group) = clip.group.as_deref() {
                gui["clipPolygon"] = json!(group);
            }
            if matches!(
                cls.as_str(),
                "Frame"
                    | "TextLabel"
                    | "TextButton"
                    | "ImageLabel"
                    | "ImageButton"
                    | "ViewportFrame"
            ) {
                let mut outline: Option<(f64, Json)> = None;
                let mut borders: Vec<(f64, Json)> = Vec::new();
                let shortest = b.w.min(b.h);
                for &stroke in &strokes {
                    if !read_bool(ctx, stroke, "Enabled", true) {
                        continue;
                    }
                    let thickness = read_f64(ctx, &stroke, "Thickness", 1.);
                    let transparency = read_f64(ctx, &stroke, "Transparency", 0.).clamp(0., 1.);
                    if thickness <= 0. || transparency >= 1. {
                        continue;
                    }
                    let is_outline = matches!(cls.as_str(), "TextLabel" | "TextButton" | "TextBox")
                        && read_enum(ctx, &stroke, "ApplyStrokeMode", 0) == 0;
                    let scaled = read_enum(ctx, &stroke, "StrokeSizingMode", 0) == 1;
                    let z = read_f64(ctx, &stroke, "ZIndex", 1.);
                    let width = if scaled && !is_outline {
                        thickness * shortest
                    } else {
                        thickness
                    };
                    let mut out = json!({"color":prop(ctx,&stroke,"Color",json!({"$color3":[0,0,0]})),"thickness":width.min(1000.),"transparency":transparency});
                    if is_outline {
                        if outline.as_ref().is_some_and(|(old, _)| z <= *old) {
                            continue;
                        }
                        out["scaled"] = json!(scaled);
                        outline = Some((z, out));
                    } else {
                        let position = read_enum(ctx, &stroke, "BorderStrokePosition", 1);
                        let join = read_enum(ctx, &stroke, "LineJoinMode", 0);
                        if position != 1 {
                            out["position"] = json!(position)
                        }
                        if join != 0 {
                            out["join"] = json!(join)
                        }
                        if let Some(gradient) = first_gradient(ctx, stroke).and_then(|g| gradient_json(ctx, &g)) {
                            out["gradient"] = gradient;
                        }
                        let insertion = borders.partition_point(|(order, _)| *order <= z);
                        borders.insert(insertion, (z, out));
                        if borders.len() > 8 {
                            borders.remove(0);
                        }
                    }
                }
                if let Some((_, value)) = outline {
                    gui["textOutline"] = value
                }
                if let Some((_, value)) = borders.last() {
                    gui["stroke"] = value.clone();
                    if borders.len() > 1 {
                        gui["borderStrokes"] =
                            json!(borders.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>())
                    }
                }
            }
            if let Some(scroll) = hit.scroll.as_deref() {
                let view = scratch.boxes[scroll];
                gui["scrollViewport"] = json!([view.w, view.h]);
                gui["scrollTarget"] = json!(scroll);
            }
            let Ok(size) = crate::render_projection::bounded_json_byte_len(&gui, MAX_BYTES - bytes) else {
                increment(&mut frame, "skippedGui");
                continue;
            };
            bytes += size;
            has_video |= cls == "VideoFrame";
            frame["gui"].as_array_mut().unwrap().push(gui);
        }
        frame["gui"].as_array_mut().unwrap().reverse();
    });
    for drawing in super::drawing::project_legacy_circles(ctx) {
        if frame["gui"].as_array().is_some_and(|a| a.len() < MAX_GUI) {
            frame["gui"].as_array_mut().unwrap().push(drawing);
        } else {
            increment(&mut frame, "skippedGui");
        }
    }
    super::visual_effects::project(ctx, &mut frame, parts);
    if !has_video {
        ctx.borrow().assets.clear_video_preview();
    }
    if ctx.borrow().assets.active() || has_video {
        super::editable::project(ctx, &mut frame);
    }
    Ok(frame)
}

/// The first UIGradient among `id`'s children that is enabled.
fn first_gradient(ctx: &WorldRef, id: &str) -> Option<String> {
    world::children(ctx, id).into_iter().find(|child| {
        ctx.borrow().nodes.class_name(child) == Some("UIGradient") && read_bool(ctx, child, "Enabled", true)
    })
}

/// A UIGradient as the UI preview paints it: `colors` as `[time, r, g, b]`
/// and `alpha` as `[time, opacity]` (1 less the Transparency), each 2 to 64
/// keypoints whose times rise from 0 to 1; `offset`, `rotation` (degrees,
/// within a turn), `scale`, `tile` (Enum.GradientTileMode: Clamp 0, Repeat 1,
/// Mirror 2) and `type` (Enum.GradientType: Linear 0, Radial 1, Conical 2,
/// Elliptical 3). `None` for one that paints nothing it could draw.
fn gradient_json(ctx: &WorldRef, id: &str) -> Option<Json> {
    let unit = |v: &Json| v.as_f64().filter(|v| v.is_finite()).map(|v| v.clamp(0., 1.));
    // Times must lie in 0..1 already, rising, from exactly 0 to exactly 1.
    let times_ok = |times: &[f64]| {
        times.len() >= 2
            && times.len() <= 64
            && times.windows(2).all(|pair| pair[0] <= pair[1])
            && times.first() == Some(&0.)
            && times.last() == Some(&1.)
    };
    let time = |v: &Json| v.as_f64().filter(|t| (0. ..=1.).contains(t));
    let color = prop(ctx, id, "Color", Json::Null);
    let mut colors = Vec::new();
    let mut times = Vec::new();
    for point in color.get("$color_sequence")?.as_array()? {
        let point = point.get("$color_keypoint").unwrap_or(point).as_array()?;
        let t = time(point.first()?)?;
        let rgb = match point.get(1)? {
            Json::Object(map) => map.get("$color3")?.as_array()?.clone(),
            Json::Array(rgb) => rgb.clone(),
            first => vec![first.clone(), point.get(2)?.clone(), point.get(3)?.clone()],
        };
        let [r, g, b] = [unit(rgb.first()?)?, unit(rgb.get(1)?)?, unit(rgb.get(2)?)?];
        times.push(t);
        colors.push(json!([t, r, g, b]));
    }
    if !times_ok(&times) {
        return None;
    }
    let transparency = prop(ctx, id, "Transparency", Json::Null);
    let mut alpha = Vec::new();
    times.clear();
    for point in transparency.get("$number_sequence")?.as_array()? {
        let point = point.get("$number_keypoint").unwrap_or(point).as_array()?;
        let t = time(point.first()?)?;
        times.push(t);
        alpha.push(json!([t, 1. - unit(point.get(1)?)?]));
    }
    if !times_ok(&times) {
        return None;
    }
    let offset = vector2(&prop(ctx, id, "Offset", json!({"$vector2":[0,0]})))?;
    if !offset.iter().all(|v| v.is_finite()) {
        return None;
    }
    let rotation = read_f64(ctx, id, "Rotation", 0.);
    let scale = read_f64(ctx, id, "Scale", 1.);
    Some(json!({
        "colors": colors,
        "alpha": alpha,
        "offset": [offset[0].clamp(-1000., 1000.), offset[1].clamp(-1000., 1000.)],
        "rotation": if rotation.is_finite() { rotation % 360. } else { 0. },
        "scale": if scale.is_finite() { scale.clamp(0.001, 1000.) } else { 1. },
        "tile": read_enum(ctx, id, "TileMode", 0),
        "type": read_enum(ctx, id, "Type", 0),
    }))
}

#[cfg(test)]
mod perf_invariants {
    use super::*;
    use crate::engine_world_projection::ProjectionContext;
    use crate::engine_world_view::SharedWorldView;
    use rove_client_core::world::WorldStore;
    use std::rc::Rc;

    #[test]
    fn projected_gui_layout_hit_test_and_render_do_not_materialize_node_wrappers() {
        let store = WorldStore::from_snapshot(&json!({
            "version": 1,
            "sequence": 3,
            "nodes": [
                {"id": "game", "class_name": "DataModel", "name": "Game", "parent": null, "properties": {}},
                {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {}},
                {"id": "players", "class_name": "Players", "name": "Players", "parent": "game", "properties": {}},
                {"id": "player", "class_name": "Player", "name": "tester", "parent": "players", "properties": {"DisplayName": "Tester"}},
                {"id": "pg", "class_name": "PlayerGui", "name": "PlayerGui", "parent": "player", "properties": {}},
                {"id": "sg", "class_name": "ScreenGui", "name": "MainGui", "parent": "pg", "properties": {
                    "Enabled": true, "DisplayOrder": 2, "ZIndexBehavior": {"$enum": {"value": 1}}
                }},
                {"id": "clip", "class_name": "Frame", "name": "Clipper", "parent": "sg", "properties": {
                    "Position": {"$udim2": [{"$udim": [0, 40]}, {"$udim": [0, 50]}]},
                    "Size": {"$udim2": [{"$udim": [0, 300]}, {"$udim": [0, 200]}]},
                    "AnchorPoint": {"$vector2": [0, 0]},
                    "Rotation": 0, "Visible": true, "ZIndex": 1, "ClipsDescendants": true
                }},
                {"id": "pad", "class_name": "UIPadding", "name": "UIPadding", "parent": "clip", "properties": {
                    "PaddingLeft": {"$udim": [0, 10]}, "PaddingTop": {"$udim": [0, 8]}
                }},
                {"id": "list", "class_name": "UIListLayout", "name": "UIListLayout", "parent": "clip", "properties": {
                    "FillDirection": {"$enum": {"value": 1}}, "SortOrder": {"$enum": {"value": 2}}, "Padding": {"$udim": [0, 4]}
                }},
                {"id": "btn1", "class_name": "TextButton", "name": "First", "parent": "clip", "properties": {
                    "Position": {"$udim2": [{"$udim": [0, 0]}, {"$udim": [0, 0]}]},
                    "Size": {"$udim2": [{"$udim": [0, 120]}, {"$udim": [0, 30]}]},
                    "Visible": true, "ZIndex": 3, "LayoutOrder": 1, "Text": "Click"
                }},
                {"id": "btn2", "class_name": "TextButton", "name": "Second", "parent": "clip", "properties": {
                    "Position": {"$udim2": [{"$udim": [0, 0]}, {"$udim": [0, 0]}]},
                    "Size": {"$udim2": [{"$udim": [0, 120]}, {"$udim": [0, 30]}]},
                    "Visible": true, "ZIndex": 5, "LayoutOrder": 2, "Text": "Next"
                }},
                {"id": "part1", "class_name": "Part", "name": "Floor", "parent": "ws", "properties": {
                    "Position": {"$vector3": [0, 0, 0]}, "Size": {"$vector3": [10, 1, 10]}
                }}
            ]
        }))
        .unwrap();
        let proj_ctx = ProjectionContext::from_parts(Arc::new(HashMap::new()), HashMap::new());
        let shared = SharedWorldView::projected(store.view(), proj_ctx);
        let header = json!({
            "version": 1,
            "sequence": 3,
            "local_player": "player",
            "display": {"size": [800, 600], "device_insets": [0, 0, 0, 0], "core_insets": [0, 0, 0, 0]},
            "services": {"Workspace": "ws", "Players": "players"}
        });
        let lua = mlua::Lua::new();
        let ctx = Rc::new(RefCell::new(
            world::World::from_snapshot(&header, Some(&shared)).unwrap(),
        ));
        super::super::scheduler::install(
            &lua,
            &Rc::new(RefCell::new(super::super::scheduler::Scheduler::new())),
        )
        .unwrap();
        super::super::errors::install(&lua).unwrap();
        super::super::enums::install(&lua).unwrap();
        super::super::numeric::install(&lua).unwrap();
        super::super::value_types::install(&lua).unwrap();
        world::install(&lua, &ctx).unwrap();
        install(&lua, &ctx).unwrap();

        let baseline_materialized = ctx.borrow().nodes.materialized_count();
        for gui_or_part in ["sg", "clip", "pad", "list", "btn1", "btn2", "part1"] {
            assert!(
                !ctx.borrow().nodes.is_materialized(gui_or_part),
                "{gui_or_part} unexpectedly materialized at baseline"
            );
        }

        assert_eq!(layout_bounds(&ctx, "btn1").unwrap(), [50., 58., 120., 30., 0.]);
        assert_eq!(layout_bounds(&ctx, "btn2").unwrap(), [50., 92., 120., 30., 0.]);
        assert!(is_visible(&ctx, "btn2"));

        let hit_names: Vec<String> = lua
            .load(
                r#"
                local pg = game:GetService("Players").tester.PlayerGui
                local hits = pg:GetGuiObjectsAtPosition(80, 70)
                local out = {}
                for i, h in ipairs(hits) do out[i] = h.Name end
                return out
                "#,
            )
            .eval()
            .unwrap();
        assert_eq!(hit_names, vec!["First", "Clipper"]);

        let rendered = render(&ctx).unwrap();
        assert_eq!(rendered["gui"].as_array().unwrap().len(), 3);
        assert_eq!(rendered["parts"].as_array().unwrap().len(), 1);
        assert_eq!(ctx.borrow().nodes.materialized_count(), baseline_materialized);
        for gui_or_part in ["sg", "clip", "pad", "list", "btn1", "btn2", "part1"] {
            assert!(
                !ctx.borrow().nodes.is_materialized(gui_or_part),
                "{gui_or_part} materialized during layout/hit-test/render"
            );
        }
    }
}

/// Layout of a GUI that isn't in a rendered tree (an unparented ScreenGui,
/// Studio's edit mode). Roblox still lays it out: the root LayerCollector
/// spans the display and each GuiObject resolves Position, Size and
/// AnchorPoint against its parent, so an offset-sized Frame reports its
/// offsets (263x107) as AbsoluteSize.
fn detached_box(ctx: &WorldRef, id: &str, display: [f64; 2], depth: usize) -> Box2 {
    let root = Box2 { w: display[0], h: display[1], scale: 1., ..Box2::default() };
    if depth > 256 || !world::is_a(ctx, id, "GuiObject") {
        return root;
    }
    let parent = ctx.borrow().nodes.get(id).and_then(|n| n.parent.clone());
    let p = match parent {
        Some(parent) if world::is_a(ctx, &parent, "GuiObject") => detached_box(ctx, &parent, display, depth + 1),
        // Inside a layer outside the DataModel, sized against that layer. A
        // layer in the DataModel keeps the display, as before.
        Some(parent) if !gui_tree_is_rooted(ctx, &parent) => match unrooted_layer_size(ctx, &parent) {
            Some([w, h]) => Box2 { w, h, scale: 1., ..Box2::default() },
            None => root,
        },
        Some(_) => root,
        None => root,
    }
    .normalized();
    let udim2 = |key: &str| -> [f64; 4] {
        world::get_property(ctx, id, key)
            .ok()
            .and_then(|v| udim2(&v))
            .map(|(x, y)| [x[0], x[1], y[0], y[1]])
            .unwrap_or([0., 0., 0., 0.])
    };
    let anchor = world::get_property(ctx, id, "AnchorPoint")
        .ok()
        .and_then(|v| v.get("$vector2").and_then(Json::as_array).cloned())
        .and_then(|a| Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?]))
        .unwrap_or([0., 0.]);
    let size = udim2("Size");
    let position = udim2("Position");
    let w = size[0] * p.w + size[1];
    let h = size[2] * p.h + size[3];
    Box2 {
        x: p.x + position[0] * p.w + position[1] - anchor[0] * w,
        y: p.y + position[2] * p.h + position[3] - anchor[1] * h,
        w,
        h,
        scale: 1.,
        basis: [p.w, p.h],
        ..Box2::default()
    }
}
