//! What GUI objects keep from earlier layouts.
//!
//! The engine stores each object's AbsolutePosition and AbsoluteSize and
//! rewrites them as it lays out: every frame, and before a script reads a
//! layout value. Rove computes them when they are read. What a real client
//! reads that is older than the tree as it stands is kept here:
//!
//! - the rectangles a GUI tree had at the last layout before a NaN or an
//!   infinity came into it, and what every later layout could still write
//!   (see `settle_bad_numbers`),
//! - where a GuiObject was in its layout parent when it lost it (see
//!   `Placement`),
//! - which ScreenGuis have been in the DataModel (see
//!   `with_unrooted_scratch`), and
//! - the TextFits a text object last read there.
//!
//! Read on a real 0.751 client, 24 Dec 2026 (probes gui1 to gui5 in
//! `~/rove-gt`).

use super::*;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;

/// Entries beyond this are dropped whole: nothing here is worth more than
/// the memory of a session that keeps writing NaN into new trees.
const MAX_ENTRIES: usize = 200_000;
/// The most objects one tree keeps rectangles for when a bad number arrives.
const MAX_TREE: usize = 50_000;
/// The largest tree whose rectangles are kept again at every layout while a
/// bad number is in it; a larger one keeps what it had when the number came.
const MAX_FOLLOWED_TREE: usize = 8_192;
/// The most GuiObjects one Folder hands a parent change on to.
const MAX_FOLDER_OBJECTS: usize = 256;
/// A parent with more children than this is not laid out to find where a
/// child that leaves it was: rows leaving a very long list with a layout
/// value read between each would lay all of it out once for each.
const MAX_PLACED_SIBLINGS: usize = 64;
/// The most objects of a subtree destroyed before its first layout that are
/// marked as never placed.
const MAX_FRESH_OBJECTS: usize = 4_096;
/// The most containers whose children's places are held between two layouts.
const MAX_ARRANGED: usize = 1_024;

/// Where a GuiObject that has no layout parent stays. The engine places an
/// object when it lays it out under a parent, and that is the last time: with
/// no GUI parent (none at all, or a Model, or a Folder outside any GUI) only
/// its size is still worked out, from its offsets, and its corner follows so
/// that the point its AnchorPoint marked stays where it was. Position and
/// AnchorPoint written later change nothing. Read on a real 0.751 client, 24
/// Dec 2026 (probes gui3 and gui4), for a 100x50 frame at {0,10},{0,20}:
///
/// - AnchorPoint 0.5, 0.5, read, `Parent = nil`: -40, -5. Position {0,70},
///   {0,80} then: still -40, -5. Size 40x20: -10, 10. AnchorPoint 1, 1 and
///   Size 60x30: -20, 5 (the anchor is still the old one).
/// - In a 300x300 frame at 100, 100: 110, 62 there, 10, 20 after `Parent =
///   nil`, after moving into a Folder that has no parent, and when the Folder
///   it is in leaves; 10, -38 after moving into a Model in the ScreenGui (the
///   same point, read from the topbar's foot).
/// - Parented and unparented with nothing read in between: 0, 0, and it
///   stays there whatever is written. The same for a frame that never had a
///   parent (0, 0 after AnchorPoint 0.5, 0.5 and any Size) and one made in a
///   Model (0, -58).
/// - Unparented at 10, 20, moved to {0,70},{0,80}, parented and unparented
///   again with nothing read: still 10, 20.
///
/// The point is where the layout had the object, in its parent's own
/// measure (probe gui5): at Position {0.5,10},{0.5,20} in a 300x300 frame it
/// reads 160, 170 after `Parent = nil`. A frame at 10, 20 two levels under a
/// ScreenGui with UIScale 2 reads 10, 20, and its parent, at 100, 100 right
/// under that ScreenGui, 200, 200. A list puts an item by its corner (the
/// second of two reads 0, 20, whatever its Position) and a grid a cell by
/// its middle: a 50x20 cell at 55, 0 that is 100x50 on its own reads 30, -15.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::rust_host) struct Placement {
    /// Where the anchor point was, counted from the layout parent's corner.
    pub(super) point: [f64; 2],
    /// The AnchorPoint that layout used.
    pub(super) anchor: [f64; 2],
    /// False for an object no layout ever placed: it stays at 0, 0.
    pub(super) laid_out: bool,
}

impl Placement {
    const NEVER: Self = Self { point: [0., 0.], anchor: [0., 0.], laid_out: false };
}

#[derive(Clone, Default)]
pub(in crate::rust_host) struct State {
    /// Last written rectangle by object, `[x, y, w, h]`, counted from the
    /// screen's corner as the engine stores it.
    kept: HashMap<Arc<str>, [f64; 4]>,
    /// ScreenGuis that have been in the DataModel, with how far the engine
    /// had laid out (`laid_out`) when each last left it.
    shown: HashMap<Arc<str>, Option<(u64, usize)>>,
    /// GuiObjects that lost their layout parent, with where they stay.
    placed: HashMap<Arc<str>, Placement>,
    /// GuiObjects given a layout parent since the engine last laid out:
    /// nothing has placed them under it yet.
    gained: RefCell<HashSet<Arc<str>>>,
    /// Where the children of a container that arranges them (a list, a
    /// grid, pages, a table) were when it lost one, until the engine lays
    /// out again: the rest only close up then, so the next one to leave was
    /// still where that layout had it.
    arranged: RefCell<HashMap<Arc<str>, HashMap<Arc<str>, Placement>>>,
    /// The order each layout whose SortOrder is Custom keeps its container's
    /// GuiObjects in (see `custom_order`).
    custom: RefCell<HashMap<Arc<str>, Vec<Arc<str>>>>,
    /// TextFits as a text object last read it in the DataModel.
    text_fits: RefCell<HashMap<Arc<str>, bool>>,
    /// How far down the world's order the engine has laid instances out, as
    /// `(order epoch, instances)`: an object made since has no rectangle yet.
    /// `None` until the first layout.
    laid_out: Cell<Option<(u64, usize)>>,
    /// GuiObjects and UI components holding a NaN or an infinity in a
    /// property layout reads.
    bad: HashSet<Arc<str>>,
    /// Objects the last layout left a position or a size unwritten for.
    unwritten: RefCell<HashSet<Arc<str>>>,
    /// Something was written since the trees holding `bad` were last kept.
    dirty: Cell<bool>,
    /// `pass` is keeping rectangles: its own reads are no new layout.
    in_pass: Cell<bool>,
}

impl State {
    pub(super) fn kept(&self, id: &str) -> Option<[f64; 4]> {
        self.kept.get(id).copied()
    }

    pub(super) fn shown(&self, id: &str) -> bool {
        self.shown.contains_key(id)
    }

    /// The ScreenGui `id` left the DataModel after the engine had laid
    /// `object` out in it.
    pub(super) fn shown_with(&self, world: &world::World, id: &str, object: &str) -> bool {
        self.shown.get(id).is_some_and(|through| !made_since(world, *through, object))
    }

    pub(super) fn placed(&self, id: &str) -> Option<Placement> {
        self.placed.get(id).copied()
    }

    /// Where each object stands in the order the layout `layout` keeps under
    /// SortOrder Custom; `None` when it keeps none (its container's own
    /// order then).
    pub(super) fn custom_places(&self, layout: &str) -> Option<HashMap<Arc<str>, usize>> {
        let custom = self.custom.borrow();
        let order = custom.get(layout).filter(|order| !order.is_empty())?;
        Some(order.iter().enumerate().map(|(place, id)| (Arc::clone(id), place)).collect())
    }

    /// Makes `order` what the layout `layout` keeps under SortOrder Custom
    /// (see `gui::set_custom_sort_function`).
    pub(super) fn keep_custom_order(&self, layout: Arc<str>, order: Vec<Arc<str>>) {
        let mut custom = self.custom.borrow_mut();
        if custom.len() >= MAX_ARRANGED {
            custom.clear();
        }
        custom.insert(layout, order);
    }

    pub(super) fn text_fits(&self, id: &str) -> Option<bool> {
        self.text_fits.borrow().get(id).copied()
    }

    pub(super) fn note_text_fits(&self, id: Arc<str>, fits: bool) {
        let mut seen = self.text_fits.borrow_mut();
        if seen.len() >= MAX_ENTRIES {
            seen.clear();
        }
        seen.insert(id, fits);
    }

    fn is_empty(&self) -> bool {
        self.kept.is_empty()
            && self.shown.is_empty()
            && self.placed.is_empty()
            && self.bad.is_empty()
            && self.gained.borrow().is_empty()
            && self.arranged.borrow().is_empty()
            && self.custom.borrow().is_empty()
            && self.text_fits.borrow().is_empty()
            && self.unwritten.borrow().is_empty()
    }

    /// Instances the world has forgotten keep nothing.
    pub(in crate::rust_host) fn forget<'a>(&mut self, ids: impl IntoIterator<Item = &'a str>) {
        if self.is_empty() {
            return;
        }
        let gained = self.gained.get_mut();
        let arranged = self.arranged.get_mut();
        let custom = self.custom.get_mut();
        let text_fits = self.text_fits.get_mut();
        let unwritten = self.unwritten.get_mut();
        for id in ids {
            self.kept.remove(id);
            self.shown.remove(id);
            self.placed.remove(id);
            self.bad.remove(id);
            gained.remove(id);
            arranged.remove(id);
            custom.remove(id);
            text_fits.remove(id);
            unwritten.remove(id);
        }
    }

    /// The world's order was renumbered from the epoch `from` to `to`
    /// (instances it forgot left it, or the services swapped slots): how far
    /// the engine had laid out still names the same instances, `through` of
    /// the old order being `shift(through)` of the new. Without it every
    /// instance made before the next layout read as laid out already: a
    /// ScreenGui made after a `GetService` that added a service fired none
    /// of its first layout's values.
    pub(in crate::rust_host) fn renumbered(&mut self, from: u64, to: u64, shift: impl Fn(usize) -> usize) {
        let moved = |mark: Option<(u64, usize)>| match mark {
            Some((epoch, through)) if epoch == from => Some((to, shift(through))),
            other => other,
        };
        self.laid_out.set(moved(self.laid_out.get()));
        for mark in self.shown.values_mut() {
            *mark = moved(*mark);
        }
    }

    fn show(&mut self, id: Arc<str>) {
        if self.shown.len() >= MAX_ENTRIES {
            self.shown.clear();
        }
        self.shown.insert(id, self.laid_out.get());
    }

    fn place(&mut self, id: Arc<str>, placement: Placement) {
        if self.placed.len() >= MAX_ENTRIES {
            self.placed.clear();
        }
        self.placed.insert(id, placement);
    }
}

/// The engine lays out: a frame goes by (`frame`), or a script reads a
/// layout value. Every instance there is now has been laid out after this,
/// and a tree with a bad number in it keeps what this layout could write.
pub(in crate::rust_host) fn pass(ctx: &WorldRef, frame: bool) {
    let bad: Vec<Arc<str>> = {
        let world = ctx.borrow();
        let memory = &world.gui_memory;
        if memory.in_pass.get() {
            return;
        }
        memory.laid_out.set(Some((world.order_epoch, world.node_order_len())));
        if !memory.gained.borrow().is_empty() {
            memory.gained.borrow_mut().clear();
        }
        if !memory.arranged.borrow().is_empty() {
            memory.arranged.borrow_mut().clear();
        }
        if memory.bad.is_empty() {
            // Every number is fine again: this layout wrote everything.
            if !memory.unwritten.borrow().is_empty() {
                memory.unwritten.borrow_mut().clear();
            }
            return;
        }
        // Received changes do not pass `before_write`; a frame takes them.
        if !(frame || memory.dirty.get()) {
            return;
        }
        memory.in_pass.set(true);
        memory.bad.iter().cloned().collect()
    };
    let mut roots: Vec<String> = Vec::new();
    for id in &bad {
        let root = tree_root(ctx, id);
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    let mut unwritten = HashSet::new();
    let mut all = true;
    for root in &roots {
        all &= follow_tree(ctx, root, &mut unwritten);
    }
    let world = ctx.borrow();
    let memory = &world.gui_memory;
    if all {
        *memory.unwritten.borrow_mut() = unwritten;
        memory.dirty.set(false);
    } else {
        memory.unwritten.borrow_mut().extend(unwritten);
    }
    memory.in_pass.set(false);
    drop(world);
    // What was kept just now is read by every layout of those trees after
    // this one.
    for root in &roots {
        forget_kept_tree(ctx, root);
    }
}

/// A property whose number layout reads.
const LAYOUT_NUMBER_KEYS: [&str; 14] = [
    "Size",
    "Position",
    "AnchorPoint",
    "Scale",
    "Padding",
    "PaddingLeft",
    "PaddingRight",
    "PaddingTop",
    "PaddingBottom",
    "CellSize",
    "CellPadding",
    "MinSize",
    "MaxSize",
    "AspectRatio",
];

/// NaN and the infinities are stored tagged (`{"$number": "nan"}`).
fn holds_bad_number(value: &Json) -> bool {
    match value {
        Json::Object(map) => map.contains_key("$number") || map.values().any(holds_bad_number),
        Json::Array(items) => items.iter().any(holds_bad_number),
        _ => false,
    }
}

/// `value` is one for `key` that leaves layout without a number. An
/// infinite MaxSize is no such thing: it is what a UISizeConstraint is made
/// with, and `Vector2.new(math.huge, 180)` is how a script limits one axis
/// alone (so the real-client probe gui15 does). Counted as bad, every tree
/// with such a constraint was laid out whole at every frame to keep what it
/// "could still write".
fn leaves_no_number(key: &str, value: &Json) -> bool {
    fn other_than_infinity(value: &Json) -> bool {
        match value {
            Json::Object(map) => {
                map.get("$number").is_some_and(|tag| tag.as_str() != Some("inf"))
                    || map.iter().any(|(key, value)| key != "$number" && other_than_infinity(value))
            }
            Json::Array(items) => items.iter().any(other_than_infinity),
            _ => false,
        }
    }
    if key == "MaxSize" {
        other_than_infinity(value)
    } else {
        holds_bad_number(value)
    }
}

/// Before `key` of `id` is written. When the new value brings a NaN or an
/// infinity into a tree whose numbers were fine, keep what every object of
/// that tree reads now: later reads fall back on it for whatever the bad
/// number leaves without a value.
pub(in crate::rust_host) fn before_write(ctx: &WorldRef, id: &str, key: &str, value: &Json) {
    let tracked = {
        let world = ctx.borrow();
        let memory = &world.gui_memory;
        if !memory.bad.is_empty() {
            memory.dirty.set(true);
        }
        memory.bad.contains(id)
    };
    match key {
        "Position" | "AnchorPoint" => settle_destroyed(ctx, id),
        "SortOrder" => sort_order_changes(ctx, id, value),
        "LayoutOrder" => layout_order_changes(ctx, id, value),
        _ => {}
    }
    if !LAYOUT_NUMBER_KEYS.contains(&key) {
        return;
    }
    let brings = leaves_no_number(key, value);
    if !brings && !tracked {
        return;
    }
    if !(world::is_a(ctx, id, "GuiObject") || world::is_a(ctx, id, "UIBase")) {
        return;
    }
    let held = |key: &str| world::get_property(ctx, id, key).is_ok_and(|old| leaves_no_number(key, &old));
    if brings {
        // Already bad: what that left without a value kept the older
        // rectangle, and everything else is still computed.
        if !held(key) {
            keep_tree(ctx, id);
        }
        if !tracked {
            let mut world = ctx.borrow_mut();
            let shared = world.nodes.shared_id(id).unwrap_or_else(|| Arc::from(id));
            let memory = &mut world.gui_memory;
            if memory.bad.len() >= MAX_ENTRIES {
                memory.bad.clear();
            }
            memory.bad.insert(shared);
            memory.dirty.set(true);
        }
    } else if !LAYOUT_NUMBER_KEYS.iter().any(|other| *other != key && held(other)) {
        ctx.borrow_mut().gui_memory.bad.remove(id);
    }
}

/// The GuiObjects in `container`, in the order they joined it.
pub(super) fn gui_objects(world: &world::World, container: &str) -> Vec<Arc<str>> {
    world
        .live_children(container)
        .into_iter()
        .filter(|child| {
            world.nodes.class_name(child).is_some_and(|class| world::class_is_a_pub(class, "GuiObject"))
        })
        .map(|child| world.nodes.shared_id(&child).unwrap_or_else(|| Arc::from(child.as_str())))
        .collect()
}

/// `kept`, less what left `container`, then what joined it since.
fn custom_order(world: &world::World, container: &str, kept: &[Arc<str>]) -> Vec<Arc<str>> {
    let present = gui_objects(world, container);
    let here: HashSet<&Arc<str>> = present.iter().collect();
    let mut order: Vec<Arc<str>> = kept.iter().filter(|id| here.contains(id)).cloned().collect();
    let known: HashSet<Arc<str>> = order.iter().cloned().collect();
    order.extend(present.iter().filter(|id| !known.contains(*id)).cloned());
    order
}

/// SortOrder Custom sorts nothing. The layout keeps the order it had when
/// its SortOrder became Custom; what joins the container later goes to the
/// end, in the order it came; an item whose LayoutOrder is written moves to
/// the end. Read on a real 0.751 client, 24 Dec 2026 (probes gui6 and gui8),
/// for items named b, a, c with LayoutOrder 3, 2, 1, made in that order: a
/// list sorted by LayoutOrder (c, a, b) stays c, a, b once Custom; a new
/// item "0" with LayoutOrder 0 makes it c, a, b, 0 and "z" with LayoutOrder
/// -5 c, a, b, 0, z; renaming b changes nothing; LayoutOrder 99 on a makes
/// it c, b, 0, z, a. A layout that was Custom before its items came keeps
/// them as they came (b, a, c). UIGridLayout and UIPageLayout do the same.
fn sort_order_changes(ctx: &WorldRef, layout: &str, value: &Json) {
    let custom = enum_value(value) == Some(1);
    let order = {
        let world = ctx.borrow();
        let memory = &world.gui_memory;
        if !custom {
            if !memory.custom.borrow().is_empty() {
                memory.custom.borrow_mut().remove(layout);
            }
            return;
        }
        if !world.nodes.class_name(layout).is_some_and(|class| world::class_is_a_pub(class, "UILayout")) {
            return;
        }
        let Some(container) = world.nodes.parent(layout).flatten() else { return };
        let was = read_prop_parsed(&world, layout, "SortOrder", enum_value).unwrap_or(0);
        if was == 1 {
            return;
        }
        let mut order = gui_objects(&world, &container);
        if order.len() > MAX_TREE {
            return;
        }
        if was == 0 {
            order.sort_by_cached_key(|id| world.nodes.header_name(id).map(|name| name.into_owned()));
        } else {
            let layout_order =
                |id: &Arc<str>| read_prop_parsed(&world, id, "LayoutOrder", Json::as_f64).unwrap_or(0.);
            order.sort_by(|a, b| {
                layout_order(a).partial_cmp(&layout_order(b)).unwrap_or(std::cmp::Ordering::Equal)
            });
        }
        order
    };
    let world = ctx.borrow();
    let shared = world.nodes.shared_id(layout).unwrap_or_else(|| Arc::from(layout));
    let mut kept = world.gui_memory.custom.borrow_mut();
    if kept.len() >= MAX_ARRANGED {
        kept.clear();
    }
    kept.insert(shared, order);
}

/// A LayoutOrder write moves the item to the end of what a Custom layout in
/// its container keeps (see `sort_order_changes`).
fn layout_order_changes(ctx: &WorldRef, id: &str, value: &Json) {
    let world = ctx.borrow();
    let memory = &world.gui_memory;
    if memory.custom.borrow().is_empty() {
        return;
    }
    let Some(container) = world.nodes.parent(id).flatten() else { return };
    if read_prop_parsed(&world, id, "LayoutOrder", Json::as_f64).unwrap_or(0.)
        == value.as_f64().unwrap_or(f64::NAN)
    {
        return;
    }
    let mut custom = memory.custom.borrow_mut();
    for (layout, kept) in custom.iter_mut() {
        if world.nodes.parent(layout).flatten().as_deref() != Some(container.as_str()) {
            continue;
        }
        let mut order = custom_order(&world, &container, kept);
        if let Some(at) = order.iter().position(|other| other.as_ref() == id) {
            let moved = order.remove(at);
            order.push(moved);
        }
        *kept = order;
    }
}

/// The root of the GUI tree `id` is in: its layer, or the last GUI ancestor
/// (past Folders) when it has none.
fn tree_root(ctx: &WorldRef, id: &str) -> String {
    let mut root = id.to_owned();
    for _ in 0..=MAX_DEPTH {
        if world::is_a(ctx, &root, "LayerCollector") {
            break;
        }
        match parent(ctx, &root) {
            Some(above) if world::is_a(ctx, &above, "GuiBase2d") || class_is(ctx, &above, "Folder") => {
                root = above
            }
            _ => break,
        }
    }
    root
}

/// The GuiObjects of the tree under `root`, `None` past `limit` of them.
fn tree_objects(world: &world::World, root: &str, limit: usize) -> Option<Vec<Arc<str>>> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(next) = pending.pop() {
        if world.nodes.class_name(&next).is_some_and(|class| world::class_is_a_pub(class, "GuiObject")) {
            if found.len() >= limit {
                return None;
            }
            found.push(world.nodes.shared_id(&next).unwrap_or_else(|| Arc::from(next.as_str())));
        }
        pending.extend(world.live_children(&next));
    }
    Some(found)
}

/// What each of `objects` reads in the tree under `root`, as `(object,
/// rectangle from the screen's corner, a position or size went unwritten)`.
fn read_tree(ctx: &WorldRef, root: &str, objects: &[Arc<str>]) -> Vec<(Arc<str>, [f64; 4], bool)> {
    let display = DisplayInfo::from_world(&ctx.borrow());
    let origin = if gui_tree_is_rooted(ctx, root) {
        unplaced_origin(ctx, root, display)
    } else {
        [0., 0.]
    };
    quiet_read_pass(ctx, root, |scratch| {
        objects
            .iter()
            .filter_map(|object| {
                let b = box_for_scratch(ctx, object, display, scratch, None, 0).ok()?;
                Some((
                    Arc::clone(object),
                    [b.x - origin[0], b.y - origin[1], b.w, b.h],
                    b.no_place || b.no_measure,
                ))
            })
            .collect()
    })
}

/// Keep the rectangle of every GuiObject in the GUI tree `id` is in, as the
/// engine's last layout wrote it.
fn keep_tree(ctx: &WorldRef, id: &str) {
    let root = tree_root(ctx, id);
    let objects = {
        let world = ctx.borrow();
        let mut objects = tree_objects(&world, &root, usize::MAX).unwrap_or_default();
        objects.truncate(MAX_TREE);
        // What the last layout could not write kept its older value then,
        // and a number mended since has not been laid out.
        let unwritten = world.gui_memory.unwritten.borrow();
        if !unwritten.is_empty() {
            objects.retain(|object| !unwritten.contains(object));
        }
        objects
    };
    if objects.is_empty() {
        return;
    }
    // An object the engine has not laid out yet has no rectangle to keep:
    // one made this frame with nothing read since.
    let (objects, fresh): (Vec<Arc<str>>, Vec<Arc<str>>) = {
        let world = ctx.borrow();
        let through = world.gui_memory.laid_out.get();
        objects.into_iter().partition(|object| !made_since(&world, through, object))
    };
    let rectangles = read_tree(ctx, &root, &objects);
    let mut world = ctx.borrow_mut();
    let memory = &mut world.gui_memory;
    if memory.kept.len() + rectangles.len() > MAX_ENTRIES {
        memory.kept.clear();
        // Other trees lost what they fell back on.
        forget_kept_layout();
    }
    for object in &fresh {
        memory.kept.remove(object);
    }
    memory.kept.extend(rectangles.into_iter().map(|(object, rectangle, _)| (object, rectangle)));
}

/// A layout of the tree under `root`, which holds a bad number: every
/// object keeps what it reads now, which is what this layout wrote and, for
/// what it could not write, what the object had. Those objects are added to
/// `unwritten`. False when the tree is too large to follow or the world is
/// in use.
fn follow_tree(ctx: &WorldRef, root: &str, unwritten: &mut HashSet<Arc<str>>) -> bool {
    let Some(objects) = tree_objects(&ctx.borrow(), root, MAX_FOLLOWED_TREE) else {
        return false;
    };
    if objects.is_empty() {
        return true;
    }
    let rectangles = read_tree(ctx, root, &objects);
    let Ok(mut world) = ctx.try_borrow_mut() else {
        return false;
    };
    let memory = &mut world.gui_memory;
    if memory.kept.len() + rectangles.len() > MAX_ENTRIES {
        memory.kept.clear();
        // Other trees lost what they fell back on.
        forget_kept_layout();
    }
    for (object, rectangle, partly) in rectangles {
        if partly {
            unwritten.insert(Arc::clone(&object));
        }
        memory.kept.insert(object, rectangle);
    }
    true
}

/// The box a ScreenGui reads against the screen, `[x, y, w, h]`.
pub(super) fn layer_box(world: &world::World, id: &str) -> Option<[f64; 4]> {
    let display = DisplayInfo::from_world(world);
    display.size?;
    let mode = read_prop_parsed(world, id, "ScreenInsets", enum_value).unwrap_or_else(|| {
        if read_prop_parsed(world, id, "IgnoreGuiInset", Json::as_bool).unwrap_or(false) {
            1
        } else {
            2
        }
    });
    display.inset_area(mode).ok()
}

/// The ScreenGuis among `ids` that are in the DataModel now.
fn layers_in_game<'a>(world: &world::World, ids: impl IntoIterator<Item = &'a str>) -> Vec<Arc<str>> {
    ids.into_iter()
        .filter(|id| world.nodes.class_name(id) == Some("ScreenGui") && rooted_in_world(world, id))
        .map(|id| world.nodes.shared_id(id).unwrap_or_else(|| Arc::from(id)))
        .collect()
}

/// `id`'s parent, or the first ancestor past the Folders it sits in, is a
/// GUI object or layer: `id` is laid out in it.
fn has_layout_parent(world: &world::World, id: &str) -> bool {
    let mut next = world.nodes.parent(id).flatten();
    for _ in 0..=MAX_DEPTH {
        let Some(current) = next else { return false };
        match world.nodes.class_name(&current) {
            Some(class) if world::class_is_a_pub(class, "GuiBase2d") => return true,
            Some("Folder") => next = world.nodes.parent(&current).flatten(),
            _ => return false,
        }
    }
    false
}

/// Where `id` is in its layout parent as the tree stands, from its
/// Position's offset and its AnchorPoint alone: right in a parent with no
/// layout and no UIScale of its own, for a Position with no scale.
fn placement_now(world: &world::World, id: &str) -> Option<Placement> {
    let props = read_gui_object_props(world, id);
    let (x, y) = props.position?;
    Some(Placement { point: [x[1], y[1]], anchor: layout_anchor(props.anchor), laid_out: true })
}

/// Where a layout of the tree as it stands puts `id` in its parent (see
/// `Placement`). `None` when that layout fails or its numbers are bad.
///
/// A parent that arranges its children is laid out once for all of them:
/// rows unparented one after another with nothing read in between each stay
/// where the list had them before the first left (the engine places nothing
/// until it lays out again), and the list is not laid out once for each.
fn placement_laid_out(ctx: &WorldRef, id: &str) -> Option<Placement> {
    let above = parent(ctx, id)?;
    let above_shared = shared_id_for(ctx, &above);
    {
        let world = ctx.borrow();
        let arranged = world.gui_memory.arranged.borrow();
        if let Some(children) = arranged.get(above_shared.as_ref()) {
            return children.get(id).copied();
        }
    }
    let display = DisplayInfo::from_world(&ctx.borrow());
    let (own, others) = quiet_read_pass(ctx, id, |scratch| {
        let pb = box_for_scratch(ctx, &above, display, scratch, None, 0).ok()?;
        ensure_modifiers(ctx, &above, &above_shared, scratch);
        let (own_scale, in_grid, in_list, children) = {
            let mods = scratch.modifiers.get(above_shared.as_ref())?;
            (
                mods.ui_scale,
                mods.grid_layout.is_some(),
                mods.list_layout.is_some() || mods.page_layout.is_some() || mods.table_layout.is_some(),
                mods.gui_children_range,
            )
        };
        // The parent's own UIScale is part of its measure; what is above it
        // is not.
        let outer = pb.scale / own_scale;
        let outer = if outer.is_finite() && outer > 0. { outer } else { 1. };
        let place = |scratch: &mut LayoutScratch, object: &str| -> Option<Placement> {
            let b = box_for_scratch(ctx, object, display, scratch, None, 0).ok()?;
            let anchor = if in_grid {
                [0.5, 0.5]
            } else if in_list {
                [0., 0.]
            } else {
                layout_anchor(read_gui_object_props(&ctx.borrow(), object).anchor)
            };
            let point = [
                (b.x - pb.x + anchor[0] * b.w) / outer,
                (b.y - pb.y + anchor[1] * b.h) / outer,
            ];
            let fine = !b.no_place
                && !b.no_measure
                && point.iter().chain(&anchor).all(|v| v.is_finite());
            fine.then_some(Placement { point, anchor, laid_out: true })
        };
        let own = place(scratch, id);
        let others = (in_grid || in_list).then(|| {
            let mut others = HashMap::new();
            for index in children.0..children.1 {
                let child = Arc::clone(&scratch.gui_children_arena[index as usize]);
                if child.as_ref() == id {
                    continue;
                }
                if let Some(placement) = place(scratch, &child) {
                    others.insert(child, placement);
                }
            }
            others
        });
        Some((own, others))
    })?;
    if let Some(mut children) = others {
        if let Some(own) = own {
            children.insert(shared_id_for(ctx, id), own);
        }
        let world = ctx.borrow();
        let mut arranged = world.gui_memory.arranged.borrow_mut();
        if arranged.len() >= MAX_ARRANGED {
            arranged.clear();
        }
        arranged.insert(above_shared, children);
    }
    own
}

/// `id` was made after the layout that reached `through` (see
/// `State::laid_out`; `None` is before the first layout). The world's order
/// is renumbered now and then, and an older mark says nothing after that:
/// everything counts as laid out.
fn made_since(world: &world::World, through: Option<(u64, usize)>, id: &str) -> bool {
    match through {
        None => true,
        Some((epoch, through)) => {
            epoch == world.order_epoch
                && world::order_position(world, id).is_some_and(|at| (at as usize) >= through)
        }
    }
}

/// The engine has not laid `id` out yet: it was made since the last layout.
fn fresh(world: &world::World, id: &str) -> bool {
    made_since(world, world.gui_memory.laid_out.get(), id)
}

/// No layout has had `id` where it is: it was made, or given a GUI parent,
/// since the engine last laid out (a frame went by, or a script read a
/// layout value).
pub(in crate::rust_host) fn new_since_layout(world: &world::World, id: &str) -> bool {
    fresh(world, id) || world.gui_memory.gained.borrow().contains(id)
}

/// Before `Position` or `AnchorPoint` of `id` is written: an object
/// destroyed with its tree stays where its last layout had it, which until
/// now could be worked out from what it holds.
fn settle_destroyed(ctx: &WorldRef, id: &str) {
    let placement = {
        let world = ctx.borrow();
        if world.nodes.is_live(id) || world.gui_memory.placed.contains_key(id) {
            return;
        }
        if !world.nodes.class_name(id).is_some_and(|class| world::class_is_a_pub(class, "GuiObject")) {
            return;
        }
        let Some(placement) = placement_now(&world, id) else { return };
        placement
    };
    let mut world = ctx.borrow_mut();
    let shared = world.nodes.shared_id(id).unwrap_or_else(|| Arc::from(id));
    world.gui_memory.place(shared, placement);
}

/// Before the instances `ids` (a subtree, its root first) are destroyed or
/// removed.
pub(in crate::rust_host) fn before_removal<'a>(
    world: &mut world::World,
    ids: impl IntoIterator<Item = &'a str> + Clone,
) {
    if !world.gui_memory.bad.is_empty() {
        world.gui_memory.dirty.set(true);
    }
    // A root that was never laid out under a parent stays at 0, 0; whatever
    // it holds was laid out in it. A subtree made and destroyed before any
    // layout was never placed at all: a frame and its child read 0, 0 after
    // their ScreenGui is destroyed with nothing read since they were made
    // (real 0.751 client, 24 Dec 2026, probe gui5).
    if let Some(root) = ids.clone().into_iter().next() {
        let is_object = |world: &world::World, id: &str| {
            world.nodes.class_name(id).is_some_and(|class| world::class_is_a_pub(class, "GuiObject"))
        };
        if fresh(world, root) {
            let unplaced: Vec<Arc<str>> = ids
                .clone()
                .into_iter()
                .filter(|id| {
                    is_object(world, id) && !world.gui_memory.placed.contains_key(*id) && fresh(world, id)
                })
                .take(MAX_FRESH_OBJECTS)
                .map(|id| world.nodes.shared_id(id).unwrap_or_else(|| Arc::from(id)))
                .collect();
            for id in unplaced {
                world.gui_memory.place(id, Placement::NEVER);
            }
        } else if is_object(world, root)
            && !world.gui_memory.placed.contains_key(root)
            && (!has_layout_parent(world, root) || world.gui_memory.gained.borrow().contains(root))
        {
            let shared = world.nodes.shared_id(root).unwrap_or_else(|| Arc::from(root));
            world.gui_memory.place(shared, Placement::NEVER);
        }
    }
    if world.nodes.class_count(&["ScreenGui"]) == 0 {
        return;
    }
    if !ids.clone().into_iter().any(|id| world.nodes.class_name(id) == Some("ScreenGui")) {
        return;
    }
    for id in layers_in_game(world, ids) {
        world.gui_memory.show(id);
    }
}

/// What `before_parent_change` found.
pub(in crate::rust_host) struct Leaving {
    /// The ScreenGuis the change may take out of the DataModel.
    layers: Vec<Arc<str>>,
    /// The GuiObjects whose layout parent the change decides: the instance
    /// itself, or what a Folder holds.
    objects: Vec<Arc<str>>,
    /// They had a layout parent before the change.
    laid_out: bool,
    /// Where each was in it, for a change that leaves them without one.
    placements: Vec<Option<Placement>>,
}

/// The GuiObjects a parent change of `id` moves to another layout parent.
fn moved_objects(world: &world::World, id: &str, class: &str) -> Vec<Arc<str>> {
    let shared = |id: &str| world.nodes.shared_id(id).unwrap_or_else(|| Arc::from(id));
    if world::class_is_a_pub(class, "GuiObject") {
        return vec![shared(id)];
    }
    if class != "Folder" {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut pending = vec![id.to_owned()];
    let mut visited = 0usize;
    while let Some(next) = pending.pop() {
        for child in world.live_children(&next) {
            visited += 1;
            if visited > MAX_FOLDER_OBJECTS * 4 || found.len() >= MAX_FOLDER_OBJECTS {
                return found;
            }
            match world.nodes.class_name(&child) {
                Some(class) if world::class_is_a_pub(class, "GuiObject") => found.push(shared(&child)),
                Some("Folder") => pending.push(child),
                _ => {}
            }
        }
    }
    found
}

/// A GuiObject parented to `id` is laid out in it, or in what a Folder
/// `id` sits in.
fn lays_out_children(world: &world::World, id: &str) -> bool {
    match world.nodes.class_name(id) {
        Some(class) if world::class_is_a_pub(class, "GuiBase2d") => true,
        Some("Folder") => has_layout_parent(world, id),
        _ => false,
    }
}

/// Before `id`'s Parent is written, to `target`.
pub(in crate::rust_host) fn before_parent_change(
    ctx: &WorldRef,
    id: &str,
    target: Option<&str>,
) -> Option<Leaving> {
    let world = ctx.borrow();
    let memory = &world.gui_memory;
    if !memory.bad.is_empty() {
        memory.dirty.set(true);
    }
    let class = world.nodes.class_name(id)?;
    let gui_object = world::class_is_a_pub(class, "GuiObject");
    let mut layers = Vec::new();
    if world.nodes.class_count(&["ScreenGui"]) != 0 && rooted_in_world(&world, id) {
        if class == "ScreenGui" {
            layers = layers_in_game(&world, [id]);
        } else if !gui_object && !world.live_children(id).is_empty() {
            // ScreenGuis under `id`: few exist, so walk up from each.
            let under: Vec<String> = world
                .nodes
                .class_ids_unordered(&["ScreenGui"])
                .into_iter()
                .filter(|screen| {
                    let mut next = world.nodes.parent(screen).flatten();
                    for _ in 0..=MAX_DEPTH {
                        match next {
                            Some(above) if above == id => return true,
                            Some(above) => next = world.nodes.parent(&above).flatten(),
                            None => return false,
                        }
                    }
                    false
                })
                .collect();
            layers = layers_in_game(&world, under.iter().map(String::as_str));
        }
    }
    let objects = moved_objects(&world, id, class);
    let laid_out = !objects.is_empty() && has_layout_parent(&world, id);
    // Only a change that leaves them with no layout parent has them keep
    // where they were.
    let keeps = laid_out && !target.is_some_and(|target| lays_out_children(&world, target));
    let placements = if keeps {
        objects
            .iter()
            .map(|object| {
                // Nothing has laid it out under this parent: it stays as it
                // was.
                if memory.gained.borrow().contains(object) || fresh(&world, object) {
                    return None;
                }
                let siblings = world
                    .nodes
                    .parent(object)
                    .flatten()
                    .map_or(0, |above| world.live_children(&above).len());
                let laid_out = (siblings <= MAX_PLACED_SIBLINGS)
                    .then(|| placement_laid_out(ctx, object))
                    .flatten();
                laid_out.or_else(|| placement_now(&world, object))
            })
            .collect()
    } else {
        Vec::new()
    };
    (!objects.is_empty() || !layers.is_empty())
        .then_some(Leaving { layers, objects, laid_out, placements })
}

/// After `id`'s Parent was written.
pub(in crate::rust_host) fn after_parent_change(ctx: &WorldRef, id: &str, leaving: Leaving) {
    let mut world = ctx.borrow_mut();
    if !leaving.objects.is_empty() {
        let laid_out_now = has_layout_parent(&world, id);
        match (leaving.laid_out, laid_out_now) {
            (true, false) => {
                for (object, placement) in leaving.objects.into_iter().zip(leaving.placements) {
                    if let Some(placement) = placement {
                        world.gui_memory.place(object, placement);
                    }
                }
            }
            (false, true) => {
                let gained = world.gui_memory.gained.get_mut();
                if gained.len() >= MAX_ENTRIES {
                    gained.clear();
                }
                gained.extend(leaving.objects);
            }
            _ => {}
        }
    }
    if leaving.layers.is_empty() || rooted_in_world(&world, id) {
        return;
    }
    for screen in leaving.layers {
        world.gui_memory.show(screen);
    }
}
