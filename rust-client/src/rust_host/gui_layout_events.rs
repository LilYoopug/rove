//! The change signals of the layout values the engine works out: a GUI
//! object's AbsolutePosition, AbsoluteSize and AbsoluteRotation, a text
//! object's TextBounds and TextFits, a ScrollingFrame's AbsoluteCanvasSize,
//! AbsoluteWindowSize and the CanvasPosition its layout keeps inside the
//! canvas, and a layout's AbsoluteContentSize, AbsoluteCellSize and
//! AbsoluteCellCount.
//!
//! Read on a real 0.751 client, 26 Dec 2026 (probes abs1, abs2 and abs3 in
//! `~/relcheck/eng-absize/gt`, in Natural Disaster Survival, an Immediate
//! place, and Murder Mystery 2, a Deferred one), the engine keeps the last
//! value it worked out for each of these, and an object's Changed and its
//! property signal fire when a layout writes a different one: once for each
//! change, with the final value, Changed first. Single precision decides
//! what is different; a NaN is never written. A layout happens
//!
//! - once a frame, after the RenderStepped and PreRender handlers and before
//!   the next frame's PreAnimation, for every enabled LayerCollector in the
//!   DataModel, wherever it is (PlayerGui, CoreGui, Workspace, Lighting,
//!   ReplicatedStorage, a Folder), hidden objects (Visible false) included,
//!   and for nothing else: a disabled ScreenGui, a GuiObject no layer holds
//!   and a tree outside the DataModel wait; and
//! - when a script reads one of these values of an object whose tree
//!   changed: the whole tree is laid out and every value in it that changed
//!   fires before the read returns, whatever holds it (a disabled ScreenGui,
//!   no parent).
//!
//! Writing a TextBox's Text also measures its TextBounds at once.
//!
//! What fires in one layout fires in the tree's order: a layer, then what
//! it holds, depth first, and a UIGridStyleLayout's values right after its
//! container's, before the container's children. Of one object, the
//! position, the size and the rotation, then the text (an object that sizes
//! itself measures its text first), the canvas and the window; of a grid,
//! its content size, cell size and cell count. An object no layout has seen
//! holds zeros (TextFits false), and the engine keeps a position counted
//! from the screen's corner: a frame at 0, 0 under the topbar fires its
//! AbsolutePosition 0, 0 at its first layout, being 58 down the screen. A
//! text object's first layout in the DataModel also changes its
//! OpenTypeFeaturesError, and a UIPageLayout's its CurrentPage.
//!
//! In an Immediate place a handler runs at the fire, inside the layout (a
//! write made in a RenderStepped handler is laid out that frame); in a
//! Deferred one the fires queue behind the frame's RenderStepped and
//! PreRender handlers (whose writes miss that frame's layout), and those of
//! a read wait for the reading thread to yield.
//!
//! Rove lays out on demand. Only what scripts watch is followed here: an
//! instance with a connection or a waiting thread on Changed or on one of
//! these property signals (`watch`). Whether its tree changed is what the
//! layouts kept by tree (`kept`) see of the world's changes: a watched
//! value is worked out again only when its tree was dropped, so nothing is
//! done for a GUI that does not change, and unwatched objects cost nothing.

use super::*;
use crate::rust_host::{immediate_signals, signals};
use mlua::Lua;
use std::time::{Duration, Instant};

/// Instances followed at once; past this a new watch is not followed (a
/// connection is never refused for it).
const MAX_ENTRIES: usize = 65_536;
/// Watched instances one read lays out besides the one read and those it is
/// in: the next reads and the frame's layout do the rest. A script that
/// writes and reads in turn, row after row of a list, has each read lay
/// the tree out again.
const READ_LIMIT: usize = 32;
/// The time one frame's layout may take; trees left over wait a frame.
const FRAME_BUDGET: Duration = Duration::from_millis(2);

#[cfg(test)]
thread_local! {
    /// Another `FRAME_BUDGET`, for tests.
    pub(in crate::rust_host) static TEST_FRAME_BUDGET: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

fn frame_budget() -> Duration {
    #[cfg(test)]
    if let Some(budget) = TEST_FRAME_BUDGET.with(std::cell::Cell::get) {
        return budget;
    }
    FRAME_BUDGET
}
/// Watched instances checked for a listener each frame.
const PRUNE_PER_FRAME: usize = 256;
/// Frames an instance may go without a listener before it is let go (a
/// thread in a `:Wait()` loop has none between two waits).
const QUIET_FRAMES: u64 = 8;

/// One of the values (`Key as usize` indexes what is kept of it).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Key {
    Position,
    Size,
    Rotation,
    TextBounds,
    TextFits,
    CanvasSize,
    WindowSize,
    ContentSize,
    CellSize,
    CellCount,
    /// Not kept: a layout that moves it back inside the canvas fires it.
    CanvasPosition,
}

/// The values kept, every key but CanvasPosition.
const KEPT_VALUES: usize = 10;

impl Key {
    const ALL: [Key; 11] = [
        Key::Position,
        Key::Size,
        Key::Rotation,
        Key::TextBounds,
        Key::TextFits,
        Key::CanvasSize,
        Key::WindowSize,
        Key::ContentSize,
        Key::CellSize,
        Key::CellCount,
        Key::CanvasPosition,
    ];

    fn name(self) -> &'static str {
        match self {
            Key::Position => "AbsolutePosition",
            Key::Size => "AbsoluteSize",
            Key::Rotation => "AbsoluteRotation",
            Key::TextBounds => "TextBounds",
            Key::TextFits => "TextFits",
            Key::CanvasSize => "AbsoluteCanvasSize",
            Key::WindowSize => "AbsoluteWindowSize",
            Key::ContentSize => "AbsoluteContentSize",
            Key::CellSize => "AbsoluteCellSize",
            Key::CellCount => "AbsoluteCellCount",
            Key::CanvasPosition => "CanvasPosition",
        }
    }

    fn of_property(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|key| key.name() == name)
    }

    const fn bit(self) -> u16 {
        1 << self as u16
    }
}

const PLACED: u16 = Key::Position.bit() | Key::Size.bit() | Key::Rotation.bit();
const TEXT: u16 = Key::TextBounds.bit() | Key::TextFits.bit();
const SCROLL: u16 = Key::CanvasSize.bit() | Key::WindowSize.bit() | Key::CanvasPosition.bit();
const LIST: u16 = Key::ContentSize.bit();
const GRID: u16 = Key::ContentSize.bit() | Key::CellSize.bit() | Key::CellCount.bit();

/// The order an object's values fire in.
const ORDER: [Key; 11] = Key::ALL;
/// The order for a text object that sizes itself: its text is measured
/// first (real client, probe abs1 T17).
const ORDER_AUTOMATIC_TEXT: [Key; 5] = [Key::TextBounds, Key::TextFits, Key::Position, Key::Size, Key::Rotation];

/// Which of the values an instance of `class` has.
fn class_keys(class: &str) -> u16 {
    match class {
        "Frame" | "ImageLabel" | "ImageButton" | "ViewportFrame" | "CanvasGroup" | "VideoFrame" | "ScreenGui"
        | "SurfaceGui" | "BillboardGui" => PLACED,
        "TextLabel" | "TextButton" | "TextBox" => PLACED | TEXT,
        "ScrollingFrame" => PLACED | SCROLL,
        "UIListLayout" | "UIPageLayout" | "UITableLayout" => LIST,
        "UIGridLayout" => GRID,
        // What most connections are made on.
        "Part" | "MeshPart" | "Model" | "Folder" | "Humanoid" | "Player" | "Players" | "Workspace" | "Camera"
        | "RemoteEvent" | "BindableEvent" | "StringValue" | "NumberValue" | "BoolValue" | "IntValue"
        | "ObjectValue" | "Tool" | "Sound" | "Attachment" | "UIStroke" | "UIGradient" | "UICorner" | "UIPadding"
        | "UIScale" => 0,
        _ if world::class_is_a_pub(class, "GuiBase2d") => PLACED,
        _ => 0,
    }
}

/// What the engine keeps of an instance whose values a script watches.
struct Watch {
    /// The values its class has (`class_keys`).
    keys: u16,
    /// Those whose property signal is watched.
    watched: u16,
    /// Its Changed is watched: every one of `keys` is.
    changed: bool,
    /// The values as the last layout wrote them, in single precision;
    /// zeros (and TextFits false) until its first.
    last: [[f32; 2]; KEPT_VALUES],
    /// A layout in the DataModel has seen it.
    measured: bool,
    /// The root of the tree it was last found in.
    root: Arc<str>,
    /// The frame it was first found without a listener, or 0.
    quiet: u64,
    /// Its tree's generation when it was last laid out (see
    /// `Watched::generations`): older, and it is to be laid out again.
    seen: u64,
}

impl Watch {
    fn needed(&self) -> u16 {
        if self.changed { self.keys } else { self.watched & self.keys }
    }
}

/// What is followed in one world.
#[derive(Default)]
struct Watched {
    world: Weak<RefCell<world::World>>,
    entries: HashMap<Arc<str>, Watch>,
    /// Watched instances by the root of their tree.
    by_root: HashMap<Arc<str>, Vec<Arc<str>>>,
    /// How many times each tree changed (a watch laid out before the last
    /// change is to be laid out again).
    generations: HashMap<Arc<str>, u64>,
    /// Roots whose trees changed since their values were last worked out.
    pending: HashSet<Arc<str>>,
    /// Of those, the ones whose instances may have gone to another tree
    /// since they were last found (see `settle`).
    unsettled: HashSet<Arc<str>>,
    /// Roots that changed and that no frame lays out (not in the DataModel,
    /// no layer, a disabled one): a read lays them out, and a change to them
    /// makes them pending again.
    parked: HashSet<Arc<str>>,
    /// Every root is.
    all_pending: bool,
    /// `kept`'s count of resets when last asked.
    resets: u64,
    /// Instances to check for listeners.
    prune: Vec<Arc<str>>,
    /// Where a tree's next layout begins (an index into its `by_root`) when
    /// its last one ran out of time or reads: a tree that changes every
    /// frame (something in it animates) still has each of its values laid
    /// out in turn, not the first ones over and over.
    resume_at: HashMap<Arc<str>, usize>,
    /// The turn of each pending tree when a frame cannot lay them all out:
    /// the lowest goes first, and one the frame's time cut short goes to the
    /// back, so a tree that takes the whole frame does not keep the others
    /// waiting for ever.
    turns: HashMap<Arc<str>, u64>,
    next_turn: u64,
}

impl Drop for Watched {
    fn drop(&mut self) {
        // What it pinned may be kept for others again.
        for (root, ids) in &self.by_root {
            kept::pin(root, -(ids.len().min(i32::MAX as usize) as i32));
        }
    }
}

#[derive(Default)]
struct State {
    worlds: HashMap<usize, Watched>,
    frame: u64,
    stats: Stats,
}

/// Counts for the session report: layouts, values worked out and fired, and
/// the instances and trees that cost the most.
#[derive(Default)]
struct Stats {
    frame_passes: u64,
    read_passes: u64,
    evaluated: u64,
    fired: u64,
    fired_by: HashMap<(Arc<str>, &'static str), u64>,
    evaluated_by: HashMap<Arc<str>, u64>,
}

/// The most instances and trees `Stats` counts one by one.
const MAX_COUNTED: usize = 4096;

impl Stats {
    fn evaluated(&mut self, root: &Arc<str>, entries: usize) {
        self.evaluated += entries as u64;
        if self.evaluated_by.len() < MAX_COUNTED || self.evaluated_by.contains_key(root) {
            *self.evaluated_by.entry(Arc::clone(root)).or_default() += entries as u64;
        }
    }

    fn fired(&mut self, fires: &[(Arc<str>, &'static str)]) {
        self.fired += fires.len() as u64;
        for (id, name) in fires {
            let key = (Arc::clone(id), *name);
            if self.fired_by.len() < MAX_COUNTED || self.fired_by.contains_key(&key) {
                *self.fired_by.entry(key).or_default() += 1;
            }
        }
    }
}

/// What is followed in one Luau VM.
#[derive(Clone, Default)]
struct Registry(Rc<RefCell<State>>);

fn registry(lua: &Lua) -> Registry {
    if let Some(registry) = lua.app_data_ref::<Registry>() {
        return registry.clone();
    }
    let registry = Registry::default();
    lua.set_app_data(registry.clone());
    registry
}

fn world_key(ctx: &WorldRef) -> usize {
    Rc::as_ptr(ctx) as usize
}

/// The values a connection or a waiting thread on `signal` watches.
fn watched_by(signal: &str) -> Option<u16> {
    if signal == "Changed" {
        return Some(u16::MAX);
    }
    Key::of_property(signal.strip_prefix("property:")?).map(Key::bit)
}

/// A value as the engine keeps it; `None` for one with a NaN in it.
fn single(values: [f64; 2]) -> Option<[f32; 2]> {
    // Adding 0 turns -0 into 0: the engine compares the numbers.
    let kept = values.map(|v| v as f32 + 0.);
    (!kept.iter().any(|v| v.is_nan())).then_some(kept)
}

/// A LayerCollector in the DataModel that is enabled: the engine lays its
/// tree out every frame.
fn each_frame(ctx: &WorldRef, root: &str) -> bool {
    let layer = {
        let world = ctx.borrow();
        world.nodes.class_name(root).is_some_and(|class| world::class_is_a_pub(class, "LayerCollector"))
            && rooted_in_world(&world, root)
    };
    layer && read_bool(ctx, root, "Enabled", true)
}

/// Whether the engine has laid `id` out where it is, as far as can be told:
/// a layout has run since it was made and placed there, and it is in a tree
/// the engine lays out every frame, or a read laid it out.
fn laid_out_before(ctx: &WorldRef, id: &str, root: &str) -> bool {
    if layout_memory::new_since_layout(&ctx.borrow(), id) {
        return false;
    }
    each_frame(ctx, root) || kept::box_of(ctx, id).is_some_and(|(_, found)| found.is_some())
}

/// The values of `id` (of `class`) a layout writes now, of those in
/// `needed`, and whether CanvasPosition was moved back into its canvas.
fn compute(ctx: &WorldRef, id: &str, class: &str, needed: u16) -> ([Option<[f32; 2]>; KEPT_VALUES], bool) {
    let mut values = [None; KEPT_VALUES];
    let mut set = |key: Key, value: Option<[f32; 2]>| values[key as usize] = value;
    if needed & PLACED != 0 {
        let placed = placed_box(ctx, id);
        // Kept counted from the screen's corner.
        set(
            Key::Position,
            single([placed.position[0] - placed.corner[0], placed.position[1] - placed.corner[1]]),
        );
        set(Key::Size, single(placed.size));
        set(Key::Rotation, single([placed.rotation, 0.]));
    }
    if needed & Key::TextBounds.bit() != 0 {
        set(Key::TextBounds, text_bounds_value(ctx, id).ok().and_then(single));
    }
    if needed & Key::TextFits.bit() != 0 {
        set(Key::TextFits, text_fits_value(ctx, id).ok().map(|fits| [f32::from(u8::from(fits)), 0.]));
    }
    if needed & Key::CanvasSize.bit() != 0 {
        set(Key::CanvasSize, canvas_size_value(ctx, id).ok().and_then(single));
    }
    if needed & Key::WindowSize.bit() != 0 {
        set(Key::WindowSize, window_size_value(ctx, id).ok().and_then(single));
    }
    if needed & Key::ContentSize.bit() != 0 {
        set(Key::ContentSize, content_size_value(ctx, id, class).ok().and_then(single));
    }
    if needed & Key::CellSize.bit() != 0 {
        set(Key::CellSize, cell_size_value(ctx, id).ok().and_then(single));
    }
    if needed & Key::CellCount.bit() != 0 {
        set(Key::CellCount, cell_count_value(ctx, id).ok().and_then(single));
    }
    let clamped = needed & Key::CanvasPosition.bit() != 0 && {
        let (before, after) = clamped_canvas_position(ctx, id);
        before != after
    };
    (values, clamped)
}

/// Lays `id` out for `watch`: what changed goes to `out`, by name, in the
/// order it fires. `rooted`: its tree is in the DataModel.
#[cfg(test)]
thread_local! {
    /// Watched instances laid out here, for tests.
    pub(in crate::rust_host) static EVALUATED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn evaluate(ctx: &WorldRef, id: &str, watch: &mut Watch, rooted: bool, out: &mut Vec<&'static str>) {
    #[cfg(test)]
    EVALUATED.with(|count| count.set(count.get() + 1));
    let Some(class) = ctx.borrow().nodes.class_name(id).map(str::to_owned) else { return };
    let needed = watch.needed();
    if needed == 0 {
        return;
    }
    let (values, clamped) = compute(ctx, id, &class, needed);
    let first = rooted && !watch.measured;
    let text = watch.keys & TEXT != 0;
    let order: &[Key] = if text && read_enum(ctx, id, "AutomaticSize", 0) != 0 { &ORDER_AUTOMATIC_TEXT } else { &ORDER };
    for &key in order {
        if needed & key.bit() != 0 {
            if key == Key::CanvasPosition {
                if clamped {
                    out.push(key.name());
                }
            } else if let Some(value) = values[key as usize] {
                if value != watch.last[key as usize] {
                    watch.last[key as usize] = value;
                    out.push(key.name());
                }
            }
        }
        // What else a first layout sets (real client, probes abs1 T01 and
        // L17): only Changed tells of it.
        if first && watch.changed {
            if key == Key::TextFits && text {
                out.push("OpenTypeFeaturesError");
            } else if key == Key::ContentSize && class == "UIPageLayout" {
                out.push("CurrentPage");
            }
        }
    }
    if rooted {
        watch.measured = true;
    }
}

/// The instances that changed, put in the order a layout of `root` fires
/// them: depth first from the root, children in their order, a
/// UIGridStyleLayout before the other children of its container.
fn tree_order(ctx: &WorldRef, root: &str, changed: &mut Vec<(Arc<str>, Vec<&'static str>)>) {
    if changed.len() < 2 {
        return;
    }
    let world = ctx.borrow();
    let mut ranks: HashMap<String, HashMap<String, i64>> = HashMap::new();
    let mut keys: Vec<(Vec<i64>, usize)> = Vec::with_capacity(changed.len());
    for (index, (id, _)) in changed.iter().enumerate() {
        let mut chain = vec![id.to_string()];
        while chain.last().is_some_and(|at| at.as_str() != root) && chain.len() <= MAX_DEPTH * 8 {
            match world.nodes.parent(chain.last().unwrap()).flatten() {
                Some(parent) => chain.push(parent),
                None => break,
            }
        }
        let mut key = Vec::with_capacity(chain.len());
        for pair in chain.windows(2).rev() {
            let (child, parent) = (&pair[0], &pair[1]);
            let ranked = ranks.entry(parent.clone()).or_insert_with(|| {
                let children = world.live_children(parent);
                let count = children.len() as i64;
                children
                    .into_iter()
                    .enumerate()
                    .map(|(at, child)| {
                        let layout = matches!(
                            world.nodes.class_name(&child),
                            Some("UIListLayout" | "UIGridLayout" | "UIPageLayout" | "UITableLayout")
                        );
                        (child, at as i64 - if layout { count } else { 0 })
                    })
                    .collect()
            });
            key.push(ranked.get(child.as_str()).copied().unwrap_or(i64::MAX));
        }
        keys.push((key, index));
    }
    drop(world);
    keys.sort();
    let mut taken: Vec<Option<(Arc<str>, Vec<&'static str>)>> = changed.drain(..).map(Some).collect();
    changed.extend(keys.into_iter().filter_map(|(_, index)| taken[index].take()));
}

impl Watched {
    /// Notes the trees `kept` dropped since the last look.
    fn absorb(&mut self, ctx: &WorldRef, screen: bool) {
        match kept::take_dropped(ctx, &mut self.resets, screen) {
            kept::Dropped::All => self.all_pending = true,
            kept::Dropped::Roots(roots) => {
                for root in roots {
                    if self.by_root.contains_key(&root) {
                        *self.generations.entry(Arc::clone(&root)).or_insert(1) += 1;
                        self.parked.remove(&root);
                        self.unsettled.insert(Arc::clone(&root));
                        self.pending.insert(root);
                    }
                }
            }
        }
        if self.all_pending {
            self.all_pending = false;
            self.parked.clear();
            for root in self.by_root.keys() {
                *self.generations.entry(Arc::clone(root)).or_insert(1) += 1;
            }
            self.pending.extend(self.by_root.keys().cloned());
            self.unsettled.extend(self.by_root.keys().cloned());
        }
    }

    /// `settle` for every root that needs it: the instances that moved are
    /// then under the root of the tree they are in.
    fn settle_all(&mut self, ctx: &WorldRef) {
        while let Some(root) = self.unsettled.iter().next().cloned() {
            self.unsettled.remove(&root);
            for moved in self.settle(ctx, &root) {
                // Laid out with the tree it came to.
                self.pending.insert(moved);
            }
        }
    }

    fn remove(&mut self, id: &str) {
        let Some(watch) = self.entries.remove(id) else { return };
        if let Some(ids) = self.by_root.get_mut(&watch.root) {
            ids.retain(|other| other.as_ref() != id);
            if ids.is_empty() {
                self.by_root.remove(&watch.root);
                self.generations.remove(&watch.root);
                self.pending.remove(&watch.root);
                self.parked.remove(&watch.root);
                self.unsettled.remove(&watch.root);
                self.resume_at.remove(&watch.root);
                self.turns.remove(&watch.root);
            }
        }
        kept::pin(&watch.root, -1);
    }

    /// Finds where the instances last found under `root` are now. Those in
    /// another tree move to it; the roots they moved to are returned.
    fn settle(&mut self, ctx: &WorldRef, root: &Arc<str>) -> Vec<Arc<str>> {
        let Some(ids) = self.by_root.remove(root) else { return Vec::new() };
        let live: Vec<bool> = {
            let world = ctx.borrow();
            ids.iter().map(|id| world.nodes.is_live(id)).collect()
        };
        let Some(roots) = kept::roots_of(ctx, &ids, &live) else {
            // Not now: they stay where they were.
            self.by_root.insert(Arc::clone(root), ids);
            return Vec::new();
        };
        let mut stay = Vec::with_capacity(ids.len());
        let mut moved = Vec::new();
        for (id, now) in ids.into_iter().zip(roots) {
            match now {
                Some(now) if now == *root => stay.push(id),
                Some(now) => {
                    if let Some(watch) = self.entries.get_mut(&id) {
                        watch.root = Arc::clone(&now);
                        // Laid out with the tree it came to.
                        watch.seen = 0;
                    }
                    kept::pin(root, -1);
                    kept::pin(&now, 1);
                    self.by_root.entry(Arc::clone(&now)).or_default().push(id);
                    if !moved.contains(&now) {
                        moved.push(now);
                    }
                }
                None => {
                    self.entries.remove(&id);
                    kept::pin(root, -1);
                }
            }
        }
        if stay.is_empty() {
            self.generations.remove(root);
            self.pending.remove(root);
            self.parked.remove(root);
            self.resume_at.remove(root);
            self.turns.remove(root);
        } else {
            self.by_root.insert(Arc::clone(root), stay);
        }
        moved
    }

    /// Lays out the watched instances under `root` that its last change
    /// left to be laid out: those `first` names (a read's object and what it
    /// is in), then at most `limit` others. What changed goes to `fires` in
    /// the order it fires. False when some were left.
    fn lay_out(
        &mut self,
        ctx: &WorldRef,
        root: &Arc<str>,
        first: &[Arc<str>],
        limit: usize,
        deadline: Option<Instant>,
        fires: &mut Vec<(Arc<str>, &'static str)>,
    ) -> bool {
        let Some(ids) = self.by_root.get(root).cloned() else { return true };
        let generation = *self.generations.entry(Arc::clone(root)).or_insert(1);
        let rooted = rooted_in_world(&ctx.borrow(), root);
        let mut changed = Vec::new();
        let mut all = true;
        let mut others = 0;
        let mut lay = |id: &Arc<str>, entries: &mut HashMap<Arc<str>, Watch>| {
            let Some(watch) = entries.get_mut(id).filter(|watch| watch.seen != generation) else { return };
            watch.seen = generation;
            let mut out = Vec::new();
            evaluate(ctx, id, watch, rooted, &mut out);
            if !out.is_empty() {
                changed.push((Arc::clone(id), out));
            }
        };
        for id in first {
            lay(id, &mut self.entries);
        }
        // From where the last layout of this tree stopped, round to it.
        let start = self.resume_at.remove(root).filter(|&at| at < ids.len()).unwrap_or(0);
        for at in (start..ids.len()).chain(0..start) {
            let id = &ids[at];
            if self.entries.get(id).is_none_or(|watch| watch.seen == generation) {
                continue;
            }
            // Out of reads, or of time once one value is on.
            if others >= limit || (others > 0 && deadline.is_some_and(|deadline| Instant::now() >= deadline)) {
                all = false;
                self.resume_at.insert(Arc::clone(root), at);
                break;
            }
            others += 1;
            lay(id, &mut self.entries);
        }
        tree_order(ctx, root, &mut changed);
        for (id, names) in changed {
            fires.extend(names.into_iter().map(|name| (Arc::clone(&id), name)));
        }
        all
    }

    /// The frame's layout of the trees the engine lays out every frame.
    fn frame(&mut self, ctx: &WorldRef) -> (Vec<(Arc<str>, &'static str)>, Vec<(Arc<str>, usize)>) {
        let mut fires = Vec::new();
        let mut laid_out = Vec::new();
        self.settle_all(ctx);
        if self.pending.is_empty() {
            return (fires, laid_out);
        }
        let started = Instant::now();
        let mut queue: Vec<Arc<str>> = self.pending.iter().cloned().collect();
        {
            // In the tree's order, but for trees still waiting from earlier
            // frames: those whose turn came longest ago go first.
            let world = ctx.borrow();
            let turns = &self.turns;
            queue.sort_by_cached_key(|root| {
                (
                    turns.get(root).copied().unwrap_or(u64::MAX),
                    world::order_position(&world, root).unwrap_or(u32::MAX),
                    Arc::clone(root),
                )
            });
        }
        let budget = frame_budget();
        let mut reached = 0;
        let mut cut = Vec::new();
        for root in &queue {
            // Every frame gets at least one tree on.
            if reached > 0 && started.elapsed() >= budget {
                break;
            }
            reached += 1;
            self.pending.remove(root);
            self.turns.remove(root);
            if !self.by_root.contains_key(root) {
                continue;
            }
            if each_frame(ctx, root) {
                // A tree the budget cuts goes on at the next frame.
                if !self.lay_out(ctx, root, &[], usize::MAX, Some(started + budget), &mut fires) {
                    self.pending.insert(Arc::clone(root));
                    cut.push(Arc::clone(root));
                }
                laid_out.push((Arc::clone(root), self.by_root.get(root).map_or(0, Vec::len)));
            } else {
                // Laid out only by a read until something changes it: what
                // is kept of it (see `settle`) notices that.
                self.parked.insert(Arc::clone(root));
            }
        }
        // What the frame did not reach stays pending and keeps its turn (or
        // takes one now); a tree it cut short goes behind them all.
        for root in &queue[reached..] {
            if !self.turns.contains_key(root) {
                self.next_turn += 1;
                self.turns.insert(Arc::clone(root), self.next_turn);
            }
        }
        for root in cut {
            self.next_turn += 1;
            self.turns.insert(root, self.next_turn);
        }
        (fires, laid_out)
    }

    /// Lets go of instances that have had no listener for a while, a few
    /// each frame.
    fn prune(&mut self, lua: &Lua, ctx: &WorldRef, frame: u64) {
        if self.prune.is_empty() {
            if frame % 16 != 0 {
                return;
            }
            self.prune = self.entries.keys().cloned().collect();
        }
        for _ in 0..PRUNE_PER_FRAME {
            let Some(id) = self.prune.pop() else { break };
            let live = ctx.borrow().nodes.is_live(&id);
            let Some(watch) = self.entries.get_mut(&id) else { continue };
            if live && listened(lua, ctx, &id, watch) {
                watch.quiet = 0;
                continue;
            }
            if live && watch.quiet == 0 {
                watch.quiet = frame;
                continue;
            }
            if !live || frame.saturating_sub(watch.quiet) >= QUIET_FRAMES {
                self.remove(&id);
            }
        }
    }
}

/// Something still listens to the values `watch` follows.
fn listened(lua: &Lua, ctx: &WorldRef, id: &str, watch: &Watch) -> bool {
    let has = |signal: &str| signals::has_receivers(lua, ctx, id, signal).unwrap_or(false);
    (watch.changed && has("Changed"))
        || Key::ALL
            .into_iter()
            .filter(|key| watch.watched & key.bit() != 0)
            .any(|key| world::with_property_signal(key.name(), has))
}

/// Fires what layouts found changed, one value at a time: in an Immediate
/// place each value's handlers run before the next fires (a thread in a
/// Changed `:Wait()` loop sees them all).
fn deliver(lua: &Lua, ctx: &WorldRef, fires: Vec<(Arc<str>, &'static str)>) -> mlua::Result<()> {
    for (id, name) in fires {
        immediate_signals::api_call(lua, || {
            world::with_property_signal(name, |signal| world::emit_named_change(lua, ctx, &id, name, signal))
        })?;
    }
    Ok(())
}

/// A connection is made, or a thread waits, on `signal` of `id`: follow the
/// layout values it watches. One no layout has had where it is starts from
/// zeros, as the engine's does, and its tree is laid out at the next frame;
/// any other starts from what it reads now.
pub(in crate::rust_host) fn watch(lua: &Lua, ctx: &WorldRef, id: &str, signal: &str) {
    let Some(wanted) = watched_by(signal) else { return };
    let keys = match ctx.try_borrow() {
        Ok(world) => world.nodes.class_name(id).map_or(0, class_keys),
        Err(_) => return,
    };
    let bits = keys & wanted;
    if bits == 0 {
        return;
    }
    let changed = signal == "Changed";
    let registry = registry(lua);
    let Ok(mut state) = registry.0.try_borrow_mut() else { return };
    let watched = state
        .worlds
        .entry(world_key(ctx))
        .or_insert_with(|| {
            let mut watched = Watched::default();
            watched.world = Rc::downgrade(ctx);
            watched
        });
    if let Some(watch) = watched.entries.get_mut(id) {
        watch.quiet = 0;
        let before = watch.needed();
        if changed {
            watch.changed = true;
        } else {
            watch.watched |= bits;
        }
        let added = watch.needed() & !before;
        if added != 0 && watch.measured {
            // Values not followed until now start from what they read.
            let Some(class) = ctx.borrow().nodes.class_name(id).map(str::to_owned) else { return };
            let (values, _) = compute(ctx, id, &class, added);
            for key in Key::ALL {
                if added & key.bit() != 0 && key != Key::CanvasPosition {
                    if let Some(value) = values[key as usize] {
                        watch.last[key as usize] = value;
                    }
                }
            }
        }
        return;
    }
    if watched.entries.len() >= MAX_ENTRIES {
        return;
    }
    let Some(root) = kept::root_of(ctx, id) else { return };
    let shared = ctx.borrow().nodes.shared_id(id).unwrap_or_else(|| Arc::from(id));
    let mut watch = Watch {
        keys,
        watched: if changed { 0 } else { bits },
        changed,
        last: [[0.; 2]; KEPT_VALUES],
        measured: false,
        root: Arc::clone(&root),
        quiet: 0,
        seen: 0,
    };
    if laid_out_before(ctx, id, &root) {
        let mut out = Vec::new();
        let rooted = rooted_in_world(&ctx.borrow(), &root);
        // As laid out already: nothing fires now, and nothing a first
        // layout changes fires later.
        watch.measured = true;
        evaluate(ctx, id, &mut watch, rooted, &mut out);
        watch.seen = *watched.generations.entry(Arc::clone(&root)).or_insert(1);
    } else {
        watched.pending.insert(Arc::clone(&root));
    }
    watched.by_root.entry(Arc::clone(&root)).or_default().push(Arc::clone(&shared));
    kept::pin(&root, 1);
    watched.entries.insert(shared, watch);
}

/// A script reads a layout value of `id`, which `value` works out: the
/// engine lays its tree out first, and what changed in it fires before the
/// read returns (in an Immediate place; in a Deferred one it waits for the
/// thread to yield), the read keeping the value it had before those
/// handlers ran. A handler that resizes what it watches, woken by another
/// thread's read, leaves that read 121 wide where it made the frame 122
/// (real 0.751 client, 26 Dec 2026, probe abs5 F03).
pub(in crate::rust_host) fn read<T>(lua: &Lua, ctx: &WorldRef, id: &str, value: impl FnOnce() -> T) -> T {
    let fires = lay_out_for_read(lua, ctx, id);
    let value = value();
    if !fires.is_empty() {
        // A read does not fail for what the layout it makes fires.
        let _ = deliver(lua, ctx, fires);
    }
    value
}

/// The layout a read of `id` makes (see `read`), and what it fires.
fn lay_out_for_read(lua: &Lua, ctx: &WorldRef, id: &str) -> Vec<(Arc<str>, &'static str)> {
    let Some(registry) = lua.app_data_ref::<Registry>().map(|registry| registry.clone()) else { return Vec::new() };
    if crate::rust_host::scheduler::is_parallel(lua) {
        return Vec::new();
    }
    let Ok(mut state) = registry.0.try_borrow_mut() else { return Vec::new() };
    {
        let Some(watched) = state.worlds.get_mut(&world_key(ctx)) else { return Vec::new() };
        if watched.entries.is_empty() {
            return Vec::new();
        }
        watched.absorb(ctx, false);
        if watched.pending.is_empty() && watched.parked.is_empty() {
            return Vec::new();
        }
        watched.settle_all(ctx);
        let Some(root) = kept::kept_root(ctx, id).or_else(|| kept::root_of(ctx, id)) else { return Vec::new() };
        let pending = watched.pending.remove(&root);
        if !(watched.parked.remove(&root) || pending) {
            return Vec::new();
        }
        // The object read and what holds it are laid out first.
        let path: Vec<Arc<str>> = {
            let world = ctx.borrow();
            let mut path = Vec::new();
            let mut at = world.nodes.shared_id(id);
            while let Some(next) = at {
                if path.len() > MAX_DEPTH * 8 {
                    break;
                }
                let done = next == root;
                if watched.entries.contains_key(&next) {
                    path.push(Arc::clone(&next));
                }
                if done {
                    break;
                }
                at = world.nodes.parent(&next).flatten().and_then(|parent| world.nodes.shared_id(&parent));
            }
            path.reverse();
            path
        };
        let mut fires = Vec::new();
        if !watched.lay_out(ctx, &root, &path, READ_LIMIT, None, &mut fires) {
            watched.pending.insert(Arc::clone(&root));
        } else {
            watched.turns.remove(&root);
        }
        let entries = watched.by_root.get(&root).map_or(0, |ids| ids.len().min(READ_LIMIT + path.len()));
        state.stats.read_passes += 1;
        state.stats.evaluated(&root, entries);
        state.stats.fired(&fires);
        fires
    }
}

/// A TextBox's Text was written: the engine measures its text at once,
/// and its TextBounds and then its TextFits fire before the Text signals
/// (real client, probes abs1 T14, abs2 A06 and abs4 T19).
pub(in crate::rust_host) fn text_box_text_written(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<()> {
    let Some(registry) = lua.app_data_ref::<Registry>().map(|registry| registry.clone()) else { return Ok(()) };
    let fires = {
        let Ok(mut state) = registry.0.try_borrow_mut() else { return Ok(()) };
        let Some(watched) = state.worlds.get_mut(&world_key(ctx)) else { return Ok(()) };
        let Some(watch) = watched.entries.get_mut(id) else { return Ok(()) };
        let needed = watch.needed() & TEXT;
        if needed == 0 || !gui_tree_is_rooted(ctx, id) {
            return Ok(());
        }
        let Some(class) = ctx.borrow().nodes.class_name(id).map(str::to_owned) else { return Ok(()) };
        let (values, _) = compute(ctx, id, &class, needed);
        let shared = ctx.borrow().nodes.shared_id(id).unwrap_or_else(|| Arc::from(id));
        let mut fires = Vec::new();
        for key in [Key::TextBounds, Key::TextFits] {
            let Some(value) = values[key as usize] else { continue };
            if needed & key.bit() != 0 && watch.last[key as usize] != value {
                watch.last[key as usize] = value;
                fires.push((Arc::clone(&shared), key.name()));
            }
        }
        fires
    };
    deliver(lua, ctx, fires)
}

/// A frame's layout: the engine lays out every enabled LayerCollector in
/// the DataModel, and what changed in them fires.
pub(in crate::rust_host) fn frame(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    layout_memory::pass(ctx, true);
    let Some(registry) = lua.app_data_ref::<Registry>().map(|registry| registry.clone()) else { return Ok(()) };
    let fires = {
        let Ok(mut state) = registry.0.try_borrow_mut() else { return Ok(()) };
        state.frame += 1;
        let frame = state.frame;
        state.worlds.retain(|_, watched| watched.world.strong_count() > 0);
        let Some(watched) = state.worlds.get_mut(&world_key(ctx)) else { return Ok(()) };
        if watched.entries.is_empty() {
            return Ok(());
        }
        watched.prune(lua, ctx, frame);
        watched.absorb(ctx, true);
        let (fires, laid_out) = watched.frame(ctx);
        state.stats.frame_passes += 1;
        for (root, entries) in &laid_out {
            state.stats.evaluated(root, *entries);
        }
        state.stats.fired(&fires);
        fires
    };
    deliver(lua, ctx, fires)
}

/// Whether layout values of `ctx` are watched (so that a frame's layout
/// may fire something).
pub(in crate::rust_host) fn watching(lua: &Lua, ctx: &WorldRef) -> bool {
    lua.app_data_ref::<Registry>().is_some_and(|registry| {
        registry
            .0
            .try_borrow()
            .ok()
            .and_then(|state| state.worlds.get(&world_key(ctx)).map(|watched| !watched.entries.is_empty()))
            .unwrap_or(true)
    })
}

/// `frame` as a task of the render step, queued behind the handlers it
/// resumed: they run first, and what they defer after it.
pub(in crate::rust_host) fn queue_frame(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    let ctx = Rc::clone(ctx);
    let layout = lua.create_function(move |lua, ()| {
        let started = Instant::now();
        let done = frame(lua, &ctx);
        crate::rust_host::frame_phases::observe_spent(lua, "gui_layout", started.elapsed());
        done
    })?;
    crate::rust_host::scheduler::enqueue(lua, layout, mlua::MultiValue::new()).map(|_| ())
}

/// How many instances are followed (for tests and diagnostics).
pub(in crate::rust_host) fn followed(lua: &Lua) -> usize {
    lua.app_data_ref::<Registry>()
        .map_or(0, |registry| registry.0.borrow().worlds.values().map(|watched| watched.entries.len()).sum())
}

/// What a session report says of the layout values followed: instances,
/// the trees they are in, and trees waiting for a layout.
pub(in crate::rust_host) fn diagnostics(lua: &Lua, ctx: &WorldRef) -> serde_json::Value {
    let Some(registry) = lua.app_data_ref::<Registry>().map(|registry| registry.clone()) else {
        return serde_json::json!({"watched": 0});
    };
    let Ok(state) = registry.0.try_borrow() else { return serde_json::Value::Null };
    let sum = |f: &dyn Fn(&Watched) -> usize| state.worlds.values().map(f).sum::<usize>();
    let name = |id: &str| {
        ctx.try_borrow().ok().and_then(|world| world::instance_full_name(&world, id).ok()).unwrap_or_else(|| id.to_owned())
    };
    let mut trees: Vec<(&Arc<str>, &u64)> = state.stats.evaluated_by.iter().collect();
    trees.sort_unstable_by(|a, b| b.1.cmp(a.1));
    let mut fired: Vec<(&(Arc<str>, &'static str), &u64)> = state.stats.fired_by.iter().collect();
    fired.sort_unstable_by(|a, b| b.1.cmp(a.1));
    let entries_in = |root: &str| state.worlds.values().map(|watched| watched.by_root.get(root).map_or(0, Vec::len)).sum::<usize>();
    serde_json::json!({
        "watched": sum(&|watched| watched.entries.len()),
        "trees": sum(&|watched| watched.by_root.len()),
        "pending": sum(&|watched| watched.pending.len()),
        "parked": sum(&|watched| watched.parked.len()),
        "frame_passes": state.stats.frame_passes,
        "read_passes": state.stats.read_passes,
        "evaluated": state.stats.evaluated,
        "fired": state.stats.fired,
        "most_laid_out_trees": trees.iter().take(8).map(|(root, n)| serde_json::json!({
            "tree": name(root), "evaluated": n, "watched": entries_in(root)})).collect::<Vec<_>>(),
        "most_fired": fired.iter().take(12).map(|((id, key), n)| serde_json::json!({
            "instance": name(id), "value": key, "fires": n})).collect::<Vec<_>>(),
    })
}
