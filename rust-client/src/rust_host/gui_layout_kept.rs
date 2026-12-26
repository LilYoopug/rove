//! What script reads of layout values leave the reads after them.
//!
//! Rove lays a GUI tree out when a script reads a layout value in it, and a
//! script that reads one usually reads many: every row of a list, every
//! button of a menu. What a pass works out is kept here by tree, and a tree
//! keeps it until something that tree's layout reads has changed, as the
//! world's sync log tells. Parts moving, other trees being written and
//! instances arriving elsewhere leave it alone: in a live game the world
//! changes every frame, and a cache that any change emptied kept nothing
//! from one frame to the next (a sweep over Brookhaven's 5,700 GUI objects
//! paid for a layout of its menus at every frame that passed meanwhile).
//!
//! A tree here is the GUI objects, layers and Folders under one root: the
//! outermost layer that only Folders are above, or with no such layer what
//! holds the topmost of them (a GuiObject in a Model is placed by what else
//! that Model holds). What its layout reads is
//!
//! - the instances in it, each one a pass read being a member (`owner`): a
//!   change to a member drops the tree, and so does a change to anything
//!   that is in it now, which is how an instance that arrives is noticed;
//! - what is above its root, by which instances those are (`above`): whether
//!   the tree is in the DataModel, on the player's screen, on a part; and
//! - the part a SurfaceGui draws on (`watched`).
//!
//! Layout also reads what `layout_memory` keeps, which changes with a write
//! to the tree or drops everything here (`forget`), and the styles of a
//! StyleSheet, which restyle an object without writing it: with one in the
//! world nothing outlives a change.
//!
//! Which trees went is also what tells `layout_events` where the layout
//! values scripts watch may have changed: each dropped root is noted for it
//! (`take_dropped`), and every time all of them go at once (another world,
//! another screen, `forget`, idleness) `RESETS` counts it. A tree that holds
//! a watched value is pinned: room is made, and idleness lets go, without it.

use super::*;
use std::borrow::Cow;
use std::collections::hash_map::Entry;
use std::hash::{Hash, Hasher};

/// The most trees kept; past it the ones read longest ago go.
const MAX_TREES: usize = 256;
/// Frames without a read after which everything kept is let go.
const IDLE_FRAMES: u32 = 600;
/// The most dropped roots noted between two `take_dropped`; past it they
/// all count as dropped.
const MAX_DROPPED: usize = 4096;

/// What layout passes work out on the way to their boxes (the fields of
/// `LayoutScratch` by these names).
#[derive(Default)]
struct PassMemo {
    auto_memo: HashMap<(Arc<str>, [u64; 21]), Box2>,
    canvas_memo: HashMap<(Arc<str>, [u64; 7]), [f64; 4]>,
    solved_lists: Vec<SolvedListEntry>,
    solved_grids: Vec<SolvedGridEntry>,
    solved_pages: Vec<SolvedPageEntry>,
    solved_tables: Vec<SolvedTableEntry>,
}

/// What the passes for one GUI tree leave the passes after them.
#[derive(Default)]
struct KeptTree {
    /// The tree hangs off the DataModel.
    rooted: bool,
    /// The instances above the root, as `above` hashes them.
    above: u64,
    /// One of those changed since `above` was taken.
    check_above: bool,
    /// Instances a pass for this tree read, as `owner` has them.
    members: Vec<Arc<str>>,
    /// Instances outside the tree its layout reads: what is above the root,
    /// and the parts its SurfaceGuis draw on.
    watched: Vec<Arc<str>>,
    /// When a pass last read in this tree (`KeptLayout::clock`).
    used: u64,
    boxes: HashMap<Arc<str>, Box2>,
    props: HashMap<Arc<str>, GuiObjectLayoutProps>,
    modifiers: HashMap<Arc<str>, NodeModifiers>,
    gui_children_arena: Vec<Arc<str>>,
    memo: PassMemo,
}

struct KeptLayout {
    world: u64,
    display: [u64; 18],
    /// The world's mutation epoch when `cursor` was taken.
    epoch: u64,
    cursor: world::SyncCursor,
    /// The world had a StyleRule or a StyleSheet then.
    styled: bool,
    trees: HashMap<Arc<str>, KeptTree>,
    /// The tree each instance a pass read is kept with.
    owner: HashMap<Arc<str>, Arc<str>>,
    /// The trees that watch an instance outside them.
    watchers: HashMap<Arc<str>, Vec<Arc<str>>>,
    clock: u64,
    /// Frames since a script last read a layout value.
    idle: u32,
    frames: u32,
    /// The roots dropped since `take_dropped` last asked, and whether more
    /// went than that (or all of them at once).
    dropped: Vec<Arc<str>>,
    dropped_all: bool,
}

thread_local! {
    static KEPT: RefCell<Option<KeptLayout>> = const { RefCell::new(None) };
    static LAST_PASS: Cell<u64> = const { Cell::new(0) };
    /// Times everything kept went at once, other than by `drop_all`.
    static RESETS: Cell<u64> = const { Cell::new(0) };
    /// Roots of trees holding a layout value a script watches, with how many
    /// watched instances each holds (see `pin`).
    static PINNED: RefCell<HashMap<Arc<str>, u32>> = RefCell::new(HashMap::new());
    /// What `ROVE_GUI_LAYOUT_CACHE=stats` reports: changes looked at, trees
    /// dropped for a member, for where a changed instance is, for what is
    /// above them, and times everything was dropped.
    static COUNTS: Cell<[u64; 5]> = const { Cell::new([0; 5]) };
}

fn count(which: usize, by: u64) {
    COUNTS.with(|counts| {
        let mut all = counts.get();
        all[which] += by;
        counts.set(all);
    });
}

/// The tree a pass reads in: its root, and whether it is in the DataModel.
#[derive(Clone)]
pub(super) struct Tree {
    pub(super) root: Arc<str>,
    pub(super) rooted: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Object,
    Layer,
    Folder,
    Component,
    Other,
}

fn kind(class: &str) -> Kind {
    match class {
        "Frame" | "ScrollingFrame" | "TextLabel" | "TextButton" | "TextBox" | "ImageLabel"
        | "ImageButton" | "ViewportFrame" | "CanvasGroup" | "VideoFrame" => Kind::Object,
        "ScreenGui" | "SurfaceGui" | "BillboardGui" => Kind::Layer,
        "Folder" => Kind::Folder,
        "UIListLayout" | "UIGridLayout" | "UIPageLayout" | "UITableLayout" | "UIPadding"
        | "UIScale" | "UISizeConstraint" | "UIAspectRatioConstraint" | "UITextSizeConstraint"
        | "UIFlexItem" => Kind::Component,
        // How an object is drawn, never where: no layout reads them (see
        // `ensure_modifiers`), and a shine that turns a UIGradient or a
        // pulsing UIStroke writes them at every frame.
        "UICorner" | "UIStroke" | "UIGradient" => Kind::Other,
        // What a live world writes most.
        "Part" | "MeshPart" | "Model" | "UnionOperation" | "Attachment" | "Weld" | "Motor6D"
        | "Humanoid" | "Sound" | "Decal" | "Texture" | "SpecialMesh" | "Bone" | "Beam"
        | "ParticleEmitter" | "Trail" | "PointLight" | "SpotLight" | "SurfaceLight"
        | "WeldConstraint" | "Script" | "LocalScript" | "ModuleScript" | "Player"
        | "Workspace" | "Camera" | "Animator" | "AnimationTrack" | "StringValue"
        | "NumberValue" | "BoolValue" | "IntValue" | "ObjectValue" | "Accessory" | "Tool" => Kind::Other,
        _ => {
            let chain = world::class_chain(class);
            let is = |base: &str| chain.iter().any(|ancestor| ancestor == base);
            if is("LayerCollector") {
                Kind::Layer
            } else if is("GuiBase2d") {
                Kind::Object
            } else if is("UIBase") {
                Kind::Component
            } else {
                Kind::Other
            }
        }
    }
}

/// Layout reads the child `id` of an instance it lays out: a GUI object or
/// a UI component. A layer or a Folder among the children is none of its
/// parent's layout, and may be in another tree.
pub(super) fn is_read_of(world: &world::World, id: &str) -> bool {
    world
        .nodes
        .class_name(id)
        .is_some_and(|class| matches!(kind(class), Kind::Object | Kind::Component))
}

/// One step up a tree: the parent of `id`, when it is a GUI object, a layer
/// or a Folder.
fn up<'a>(nodes: &'a world::NodeMap, id: &str) -> Option<(Cow<'a, str>, Kind)> {
    let parent = nodes.parent_str(id)??;
    let above = kind(nodes.class_name(&parent)?);
    matches!(above, Kind::Object | Kind::Layer | Kind::Folder).then_some((parent, above))
}

/// The way up from `id` to the root of its tree, `id` first: through the
/// GUI objects, layers and Folders it is in to the outermost layer that
/// only Folders are above, else to what holds the topmost of them. `None`
/// for an instance the world does not have.
fn path_to_root(nodes: &world::NodeMap, id: &str) -> Option<Vec<Arc<str>>> {
    let mut at = kind(nodes.class_name(id)?);
    let mut path = vec![nodes.shared_id(id)?];
    let mut layer = None;
    loop {
        match at {
            Kind::Layer => layer = Some(path.len()),
            Kind::Object => layer = None,
            _ => {}
        }
        if path.len() > MAX_DEPTH * 8 {
            return None;
        }
        let Some((parent, above)) = up(nodes, &path[path.len() - 1]) else { break };
        path.push(nodes.shared_id(&parent)?);
        at = above;
    }
    match layer {
        Some(through) => path.truncate(through),
        None => {
            if let Some(holder) = holder(nodes, &path[path.len() - 1]) {
                path.push(holder);
            }
        }
    }
    Some(path)
}

/// What holds `top`, the topmost GUI object or Folder of a tree no layer
/// roots.
fn holder(nodes: &world::NodeMap, top: &str) -> Option<Arc<str>> {
    nodes.shared_id(&nodes.parent_str(top)??)
}

/// What is above `root`, hashed by instance and class, whether the way up
/// from `root` ends at the DataModel, and the instances themselves.
fn above(nodes: &world::NodeMap, root: &str) -> (u64, bool, Vec<Arc<str>>) {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let mut ids = Vec::new();
    let mut top = nodes.class_name(root);
    let mut next = nodes.parent_str(root).flatten();
    while let Some(id) = next {
        if ids.len() > MAX_DEPTH * 8 {
            top = None;
            break;
        }
        top = nodes.class_name(&id);
        id.hash(&mut hasher);
        top.hash(&mut hasher);
        next = nodes.parent_str(&id).flatten();
        ids.push(nodes.shared_id(&id).unwrap_or_else(|| Arc::from(id.as_ref())));
    }
    (hasher.finish(), top == Some("DataModel"), ids)
}

/// A change to the watched instance `id` may change what a tree reads of
/// it: a part's Size, or anything about a GUI object. Of anything else a
/// tree reads only that it is there.
fn read_closely(nodes: &world::NodeMap, id: &str) -> bool {
    nodes
        .class_name(id)
        .is_none_or(|class| kind(class) != Kind::Other || world::class_is_a_pub(class, "BasePart"))
}

fn display_key(display: &DisplayInfo) -> [u64; 18] {
    let mut key = [0; 18];
    let mut at = 0;
    let mut put = |value: f64| {
        key[at] = value.to_bits();
        at += 1;
    };
    put(f64::from(u8::from(display.size.is_some())));
    display.size.unwrap_or_default().into_iter().for_each(&mut put);
    display.device_insets.into_iter().for_each(&mut put);
    display.core_insets.into_iter().for_each(&mut put);
    put(f64::from(u8::from(display.topbar_insets.is_some())));
    display.topbar_insets.unwrap_or_default().into_iter().for_each(&mut put);
    put(display.topbar_left);
    key
}

impl KeptLayout {
    fn new(world: &world::World, display: [u64; 18]) -> Self {
        KeptLayout {
            world: world.uid,
            display,
            epoch: world.nodes.epoch(),
            cursor: world.nodes.sync_cursor(),
            styled: world.nodes.class_count(&["StyleRule", "StyleSheet"]) != 0,
            trees: HashMap::new(),
            owner: HashMap::new(),
            watchers: HashMap::new(),
            clock: 0,
            idle: 0,
            frames: 0,
            dropped: Vec::new(),
            dropped_all: false,
        }
    }

    fn drop_all(&mut self) {
        if !self.trees.is_empty() {
            count(4, 1);
            self.dropped_all = true;
            self.dropped = Vec::new();
        }
        self.trees.clear();
        self.owner.clear();
        self.watchers.clear();
    }

    fn drop_tree(&mut self, root: &str) {
        let Some((root, tree)) = self.trees.remove_entry(root) else { return };
        if !self.dropped_all {
            if self.dropped.len() < MAX_DROPPED {
                self.dropped.push(Arc::clone(&root));
            } else {
                self.dropped_all = true;
                self.dropped = Vec::new();
            }
        }
        let root = root.as_ref();
        for member in &tree.members {
            if self.owner.get(member).is_some_and(|owner| owner.as_ref() == root) {
                self.owner.remove(member);
            }
        }
        for watched in &tree.watched {
            if let Some(roots) = self.watchers.get_mut(watched) {
                roots.retain(|other| other.as_ref() != root);
                if roots.is_empty() {
                    self.watchers.remove(watched);
                }
            }
        }
    }

    /// Makes `tree` the one `id` is kept with, unless another has it.
    fn own(owner: &mut HashMap<Arc<str>, Arc<str>>, root: &Arc<str>, tree: &mut KeptTree, id: Arc<str>) {
        if let Entry::Vacant(slot) = owner.entry(id) {
            tree.members.push(Arc::clone(slot.key()));
            slot.insert(Arc::clone(root));
        }
    }

    fn watch(watchers: &mut HashMap<Arc<str>, Vec<Arc<str>>>, root: &Arc<str>, tree: &mut KeptTree, id: Arc<str>) {
        if tree.watched.contains(&id) {
            return;
        }
        watchers.entry(Arc::clone(&id)).or_default().push(Arc::clone(root));
        tree.watched.push(id);
    }

    /// Drops the trees something changed in since `cursor`.
    fn catch_up(&mut self, world: &world::World) {
        let nodes = &world.nodes;
        let styled = nodes.class_count(&["StyleRule", "StyleSheet"]) != 0;
        let mut whole = styled || self.styled;
        if !whole && !self.trees.is_empty() {
            let mut gone: Vec<Arc<str>> = Vec::new();
            let (trees, owner, watchers) = (&mut self.trees, &self.owner, &self.watchers);
            let mut seen = 0;
            let told = nodes.general_changes_since(self.cursor, |id| {
                seen += 1;
                if let Some(root) = owner.get(id) {
                    count(1, 1);
                    gone.push(Arc::clone(root));
                }
                if let Some(roots) = watchers.get(id) {
                    let closely = read_closely(nodes, id);
                    for root in roots {
                        if closely {
                            count(3, 1);
                            gone.push(Arc::clone(root));
                        } else if let Some(tree) = trees.get_mut(root) {
                            tree.check_above = true;
                        }
                    }
                }
                // The tree it is in now: one it has just come into, or one
                // no pass has read it in.
                tree_of_changed(nodes, id, owner, |root| {
                    if let Some((root, _)) = trees.get_key_value(root) {
                        count(2, 1);
                        gone.push(Arc::clone(root));
                    }
                });
            });
            count(0, seen);
            if told {
                for root in gone {
                    self.drop_tree(&root);
                }
            } else {
                whole = true;
            }
        }
        if whole {
            self.drop_all();
        }
        self.styled = styled;
        self.epoch = nodes.epoch();
        self.cursor = nodes.sync_cursor();
    }

    /// The tree `id` is kept with, as the world stands; with `make`, one
    /// for it when there is none yet.
    fn tree(&mut self, world: &world::World, id: &str, make: bool) -> Option<Tree> {
        let nodes = &world.nodes;
        let root = match self.owner.get(id) {
            Some(root) => Arc::clone(root),
            None if make => {
                let path = path_to_root(nodes, id)?;
                let root = Arc::clone(path.last()?);
                if !self.trees.contains_key(&root) {
                    self.make_room();
                    let (hash, rooted, ids) = above(nodes, &root);
                    let mut tree = KeptTree { rooted, above: hash, ..KeptTree::default() };
                    for id in ids {
                        Self::watch(&mut self.watchers, &root, &mut tree, id);
                    }
                    self.trees.insert(Arc::clone(&root), tree);
                }
                let tree = self.trees.get_mut(&root)?;
                for node in path {
                    Self::own(&mut self.owner, &root, tree, node);
                }
                root
            }
            None => return None,
        };
        let tree = self.trees.get_mut(&root)?;
        if tree.check_above {
            let (hash, rooted, _) = above(nodes, &root);
            if hash != tree.above || rooted != tree.rooted {
                count(3, 1);
                self.drop_tree(&root);
                // What is above it is new: start it again.
                return if make { self.tree(world, id, true) } else { None };
            }
            tree.check_above = false;
        }
        self.clock += 1;
        tree.used = self.clock;
        Some(Tree { root, rooted: tree.rooted })
    }

    /// Lets the trees read longest ago go when there are too many. A pinned
    /// tree stays, and does not count.
    fn make_room(&mut self) {
        let pinned = PINNED.with(|pinned| {
            let pinned = pinned.borrow();
            if pinned.is_empty() { 0 } else { self.trees.keys().filter(|root| pinned.contains_key(*root)).count() }
        });
        if self.trees.len() < MAX_TREES + pinned {
            return;
        }
        let mut by_use: Vec<(u64, Arc<str>)> = PINNED.with(|pinned| {
            let pinned = pinned.borrow();
            self.trees
                .iter()
                .filter(|(root, _)| !pinned.contains_key(*root))
                .map(|(root, tree)| (tree.used, Arc::clone(root)))
                .collect()
        });
        by_use.sort_unstable_by_key(|(used, _)| *used);
        for (_, root) in by_use.into_iter().take(MAX_TREES / 2) {
            self.drop_tree(&root);
        }
    }
}

/// Calls `found` with the root of the tree the changed instance `id` is in
/// now, when layout reads instances of its kind. An instance on the way up
/// that a tree already has ends the walk, its tree being the one, unless a
/// layer was passed that may be a root itself.
fn tree_of_changed(
    nodes: &world::NodeMap,
    id: &str,
    owner: &HashMap<Arc<str>, Arc<str>>,
    found: impl FnOnce(&str),
) {
    let Some(mut at) = nodes.class_name(id).map(kind) else { return };
    if at == Kind::Other {
        return;
    }
    let mut current = Cow::Borrowed(id);
    let mut layer: Option<Cow<'_, str>> = None;
    for _ in 0..=MAX_DEPTH * 8 {
        match at {
            Kind::Layer => layer = Some(current.clone()),
            Kind::Object => layer = None,
            _ => {}
        }
        let Some((parent, above)) = up(nodes, &current) else {
            match layer {
                Some(layer) => found(&layer),
                None => match nodes.parent_str(&current).flatten() {
                    Some(holder) if nodes.class_name(&holder).is_some() => found(&holder),
                    _ => found(&current),
                },
            }
            return;
        };
        if layer.is_none() {
            if let Some(root) = owner.get(parent.as_ref()) {
                found(root);
                return;
            }
        }
        current = parent;
        at = above;
    }
}

/// Runs `f` on what is kept for `ctx`'s world as it stands now.
fn with_kept<R>(ctx: &WorldRef, f: impl FnOnce(&mut KeptLayout, &world::World) -> R) -> Option<R> {
    KEPT.with(|cell| {
        let mut slot = cell.try_borrow_mut().ok()?;
        let world = ctx.try_borrow().ok()?;
        let display = display_key(&DisplayInfo::from_world(&world));
        match slot.as_mut() {
            Some(kept) if kept.world == world.uid && kept.display == display => {
                if kept.epoch != world.nodes.epoch() {
                    kept.catch_up(&world);
                }
            }
            other => {
                if other.is_some() {
                    reset();
                }
                started(match other {
                    None => Started::First,
                    Some(kept) if kept.world != world.uid => Started::World,
                    Some(kept) => {
                        if report() && SCREENS_TOLD.with(|told| told.replace(told.get() + 1)) < 8 {
                            eprintln!(
                                "GUI layout kept: the screen was {:?} and is {:?}",
                                kept.display.map(f64::from_bits),
                                display.map(f64::from_bits)
                            );
                        }
                        Started::Display
                    }
                });
                *slot = Some(KeptLayout::new(&world, display));
            }
        }
        let kept = slot.as_mut()?;
        kept.idle = 0;
        Some(f(kept, &world))
    })
}

/// The tree a read of `id` is laid out in.
pub(super) fn tree_of(ctx: &WorldRef, id: &str) -> Option<Tree> {
    with_kept(ctx, |kept, world| kept.tree(world, id, true)).flatten()
}

/// What an earlier pass left for `id`: whether its tree is in the
/// DataModel, and its box when a pass found it.
pub(super) fn box_of(ctx: &WorldRef, id: &str) -> Option<(bool, Option<Box2>)> {
    with_kept(ctx, |kept, world| {
        let tree = kept.tree(world, id, false)?;
        Some((tree.rooted, kept.trees.get(&tree.root)?.boxes.get(id).copied()))
    })
    .flatten()
}

/// Hands `scratch` what the passes before it worked out in `tree`.
pub(super) fn resume(scratch: &mut LayoutScratch, tree: &Tree) {
    scratch.pass = LAST_PASS.with(|last| {
        last.set(last.get() + 1);
        last.get()
    });
    scratch.keeping = true;
    KEPT.with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return };
        let Some(kept) = slot.as_mut().and_then(|kept| kept.trees.get_mut(&tree.root)) else { return };
        scratch.kept_boxes = std::mem::take(&mut kept.boxes);
        scratch.props = std::mem::take(&mut kept.props);
        scratch.modifiers = std::mem::take(&mut kept.modifiers);
        scratch.gui_children_arena = std::mem::take(&mut kept.gui_children_arena);
        let memo = std::mem::take(&mut kept.memo);
        scratch.auto_memo = memo.auto_memo;
        scratch.canvas_memo = memo.canvas_memo;
        scratch.solved_lists = memo.solved_lists;
        scratch.solved_grids = memo.solved_grids;
        scratch.solved_pages = memo.solved_pages;
        scratch.solved_tables = memo.solved_tables;
    });
}

/// Keeps what the pass in `scratch` found for the passes after it in
/// `tree`. What rests on a guess (see `LayoutScratch::used_provisional`)
/// is not kept: its boxes, and the answers worked out on the way to them.
pub(super) fn keep(scratch: &mut LayoutScratch, tree: &Tree) {
    scratch.keeping = false;
    let mut boxes = std::mem::take(&mut scratch.kept_boxes);
    let props = std::mem::take(&mut scratch.props);
    let modifiers = std::mem::take(&mut scratch.modifiers);
    let arena = std::mem::take(&mut scratch.gui_children_arena);
    let seen = std::mem::take(&mut scratch.seen);
    let outside = std::mem::take(&mut scratch.outside);
    let mut memo = PassMemo::default();
    if !scratch.used_provisional {
        if boxes.len() + scratch.boxes.len() > 16_384 {
            boxes.clear();
        }
        boxes.extend(scratch.boxes.drain());
        if scratch.auto_memo.len() <= 16_384 && scratch.canvas_memo.len() <= 4096 {
            memo = PassMemo {
                auto_memo: std::mem::take(&mut scratch.auto_memo),
                canvas_memo: std::mem::take(&mut scratch.canvas_memo),
                solved_lists: std::mem::take(&mut scratch.solved_lists),
                solved_grids: std::mem::take(&mut scratch.solved_grids),
                solved_pages: std::mem::take(&mut scratch.solved_pages),
                solved_tables: std::mem::take(&mut scratch.solved_tables),
            };
        }
    }
    KEPT.with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return };
        let Some(kept) = slot.as_mut() else { return };
        let Some(into) = kept.trees.get_mut(&tree.root) else { return };
        into.boxes = boxes;
        into.memo = memo;
        // What an instance holds is the same for every pass; ranges into
        // the arena go with it.
        if modifiers.len() <= 32_768 && arena.len() <= 262_144 {
            into.props = props;
            into.modifiers = modifiers;
            into.gui_children_arena = arena;
        }
        for id in seen {
            KeptLayout::own(&mut kept.owner, &tree.root, into, id);
        }
        for id in outside {
            KeptLayout::watch(&mut kept.watchers, &tree.root, into, id);
        }
    });
}

/// Drops everything kept: something layout reads changed that is no change
/// to an instance.
pub(in crate::rust_host) fn forget() {
    KEPT.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            if slot.is_some() {
                started(Started::Forgotten);
                reset();
            }
            *slot = None;
        }
    });
}

/// Drops what is kept for the tree `id` is in: something its layout reads
/// changed that is no change to an instance.
pub(in crate::rust_host) fn forget_tree(ctx: &WorldRef, id: &str) {
    KEPT.with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return };
        let Some(kept) = slot.as_mut() else { return };
        let Ok(world) = ctx.try_borrow() else {
            started(Started::Unknown);
            reset();
            *slot = None;
            return;
        };
        if kept.world != world.uid {
            return;
        }
        let root = match kept.owner.get(id) {
            Some(root) => Some(Arc::clone(root)),
            None => path_to_root(&world.nodes, id).and_then(|path| path.last().cloned()),
        };
        match root {
            Some(root) => kept.drop_tree(&root),
            None => {
                started(Started::Unknown);
                reset();
                *slot = None;
            }
        }
    });
}

/// Everything kept went at once: whatever watched the trees it held has to
/// look again at all of them.
fn reset() {
    RESETS.with(|resets| resets.set(resets.get().wrapping_add(1)));
}

/// The trees dropped since the caller last asked (see `take_dropped`).
pub(super) enum Dropped {
    Roots(Vec<Arc<str>>),
    /// Every tree, or more than were noted one by one.
    All,
}

/// The roots of the trees dropped since the last call, after catching up
/// with the world's changes. `seen` is the caller's count of `RESETS`: a
/// reset since it was taken drops every tree. Asking keeps nothing from
/// going idle: only reads do.
/// With `screen`, a screen that changed since what is kept was laid out on
/// it drops everything now; without, the next read or frame finds that.
pub(super) fn take_dropped(ctx: &WorldRef, seen: &mut u64, screen: bool) -> Dropped {
    KEPT.with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return Dropped::All };
        let Ok(world) = ctx.try_borrow() else { return Dropped::All };
        let mut roots = Vec::new();
        let mut all = false;
        match slot.as_mut() {
            Some(kept) if kept.world == world.uid => {
                let display = if screen { display_key(&DisplayInfo::from_world(&world)) } else { kept.display };
                if kept.display != display {
                    // The screen changed: nothing kept holds, as the next
                    // read would find.
                    started(Started::Display);
                    reset();
                    *slot = Some(KeptLayout::new(&world, display));
                } else {
                    if kept.epoch != world.nodes.epoch() {
                        kept.catch_up(&world);
                    }
                    roots = std::mem::take(&mut kept.dropped);
                    all = std::mem::take(&mut kept.dropped_all);
                }
            }
            // Nothing, or another world's: `RESETS` tells what went.
            _ => {}
        }
        let resets = RESETS.with(Cell::get);
        if *seen != resets {
            *seen = resets;
            all = true;
        }
        if all { Dropped::All } else { Dropped::Roots(roots) }
    })
}

/// The root of the tree `id` is kept with, made now if there is none:
/// what is above it and on the way to it are then watched for changes.
pub(super) fn root_of(ctx: &WorldRef, id: &str) -> Option<Arc<str>> {
    tree_of(ctx, id).map(|tree| tree.root)
}

/// The root of the tree `id` is kept with, when one is: no tree is made,
/// and nothing is caught up (as `take_dropped` just did).
pub(super) fn kept_root(ctx: &WorldRef, id: &str) -> Option<Arc<str>> {
    KEPT.with(|cell| {
        let slot = cell.try_borrow().ok()?;
        let kept = slot.as_ref()?;
        (kept.world == ctx.try_borrow().ok()?.uid).then(|| kept.owner.get(id).cloned()).flatten()
    })
}

/// `root_of` for each of `ids`, with one look at what is kept: `None` for
/// one `live` says is gone (or the world does not place). `None` in all when
/// what is kept cannot be reached now.
pub(super) fn roots_of(ctx: &WorldRef, ids: &[Arc<str>], live: &[bool]) -> Option<Vec<Option<Arc<str>>>> {
    with_kept(ctx, |kept, world| {
        ids.iter()
            .zip(live)
            .map(|(id, &live)| if live { kept.tree(world, id, true).map(|tree| tree.root) } else { None })
            .collect()
    })
}

/// Keeps the tree `root` past `make_room` and idleness while `pinned`
/// watched instances are in it.
pub(super) fn pin(root: &Arc<str>, delta: i32) {
    // Also while the thread ends (a VM dropped then lets go of its pins).
    let _ = PINNED.try_with(|pinned| {
        let Ok(mut pinned) = pinned.try_borrow_mut() else { return };
        let count = pinned.entry(Arc::clone(root)).or_insert(0);
        *count = count.saturating_add_signed(delta);
        if *count == 0 {
            pinned.remove(root.as_ref());
        }
    });
}

/// A frame went by. What is kept follows the world's changes while scripts
/// go on reading (the sync log keeps only so many), and is let go once they
/// have stopped.
pub(in crate::rust_host) fn frame(ctx: &WorldRef) {
    if report() {
        report_starts();
    }
    KEPT.with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return };
        let Some(kept) = slot.as_mut() else { return };
        let Ok(world) = ctx.try_borrow() else { return };
        if kept.world != world.uid {
            return;
        }
        kept.idle += 1;
        if kept.idle > IDLE_FRAMES {
            started(Started::Idle);
            // What holds a watched value stays: its changes are how the
            // values are known to change (see `layout_events`).
            let unpinned: Vec<Arc<str>> = PINNED.with(|pinned| {
                let pinned = pinned.borrow();
                if pinned.is_empty() {
                    return Vec::new();
                }
                kept.trees.keys().filter(|root| !pinned.contains_key(*root)).cloned().collect()
            });
            if unpinned.len() == kept.trees.len() {
                reset();
                *slot = None;
                return;
            }
            for root in unpinned {
                kept.drop_tree(&root);
            }
            kept.idle = 0;
        }
        if kept.epoch != world.nodes.epoch() {
            kept.catch_up(&world);
        }
        kept.frames = kept.frames.wrapping_add(1);
        if kept.frames % 300 == 0 && report() {
            let [changes, member, place, above, whole] = COUNTS.with(Cell::take);
            let boxes: usize = kept.trees.values().map(|tree| tree.boxes.len()).sum();
            eprintln!(
                "GUI layout kept: {} trees, {} boxes, {} instances; since last: {changes} changes, dropped {member} for a member, {place} for a place, {above} for what is above, all {whole} times",
                kept.trees.len(),
                boxes,
                kept.owner.len(),
            );
        }
    });
}

/// Why everything kept was let go and started again.
#[derive(Clone, Copy)]
enum Started {
    /// Nothing was kept.
    First,
    /// Another world read.
    World,
    /// The screen changed.
    Display,
    /// `forget` was called.
    Forgotten,
    /// No read for `IDLE_FRAMES` frames.
    Idle,
    /// `forget_tree` could not tell which tree.
    Unknown,
}

thread_local! {
    static STARTS: Cell<[u64; 6]> = const { Cell::new([0; 6]) };
    static STARTS_TOLD: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
    static SCREENS_TOLD: Cell<u32> = const { Cell::new(0) };
}

fn started(why: Started) {
    if report() {
        STARTS.with(|starts| {
            let mut all = starts.get();
            all[why as usize] += 1;
            starts.set(all);
        });
    }
}

/// With `ROVE_GUI_LAYOUT_CACHE=stats`: every five seconds, how often
/// everything kept went and why.
fn report_starts() {
    let now = std::time::Instant::now();
    let due = STARTS_TOLD.with(|told| match told.get() {
        Some(last) if now.duration_since(last).as_secs() < 5 => false,
        _ => {
            told.set(Some(now));
            true
        }
    });
    if !due {
        return;
    }
    let [first, world, display, forgotten, idle, unknown] = STARTS.with(Cell::take);
    if first + world + display + forgotten + idle + unknown != 0 {
        eprintln!(
            "GUI layout kept: started {first} times from nothing, {world} for another world, {display} for the screen; let go {forgotten} times when told, {idle} idle, {unknown} for a tree it could not tell"
        );
    }
}

fn report() -> bool {
    static REPORT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *REPORT.get_or_init(|| std::env::var("ROVE_GUI_LAYOUT_CACHE").as_deref() == Ok("stats"))
}

/// How many trees keep something, and how many boxes between them, as of
/// the last read.
#[cfg(test)]
pub(super) fn counts() -> (usize, usize) {
    KEPT.with(|cell| {
        cell.borrow().as_ref().map_or((0, 0), |kept| {
            let trees = kept.trees.values().filter(|tree| !tree.boxes.is_empty()).count();
            (trees, kept.trees.values().map(|tree| tree.boxes.len()).sum())
        })
    })
}
