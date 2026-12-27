//! What a script sees of instances a received removal took out of the
//! DataModel while it was still running, or before it ran.
//!
//! A real client takes a replicated instance out of the DataModel by
//! unparenting it. PlayerRemoving, CollectionService's instance-removed
//! signal and DescendantRemoving run before the parent changes, and
//! ChildRemoved and AncestryChanged right after it, all Immediate
//! (`Workspace.SignalBehavior` Default is Immediate on 0.751). Nothing is
//! destroyed: the descendants stay under their parents for good (probe dwq,
//! 27 Dec 2026: a removed character kept its 319 descendants, connected),
//! so only a removed root needs a view (a tree a "destroy" action takes apart
//! has one for every instance in it). It reads a replication packet item by
//! item, running each item's handlers to their first yield before it reads
//! the next, and it never reads one while a script is running. So no script
//! finds a removed instance without its parent before that removal's
//! handlers have run: a tag-removed handler that walks `item.Parent.Parent`
//! of a removed tagged item finds its folder and owner, and so does a
//! handler of an earlier item (or an earlier packet) that walks every item a
//! binder lists, one removed later included (Jailbreak's InventoryItem and
//! HotbarItem binders, walked by HotbarItemSystem.updateDisplayOrder and
//! InventoryItemSystem.getInventoryItemsFor).
//!
//! Rove commits a whole receipt before it publishes the receipt's events and
//! runs the handlers at a later scheduler step, after any receipt that came
//! in meanwhile, and VM preemption can cut a script's run across receipts (a
//! real client never applies replication inside a run: checked on 0.751).
//! This keeps each removal's old parents for the runs that came before it on
//! a real client's timeline: a run cut before the receipt arrived (Jailbreak's
//! main LocalScript, cut during init, walking the InventoryItem binder), and
//! a handler of an earlier item or an earlier receipt, with the threads it
//! defers. Each run has a stamp (`scheduler::run_stamp`; code it calls,
//! coroutines it resumes and threads it spawns share the outermost run's): a
//! received entry's is its enqueue sequence, any other run takes one when it
//! starts and keeps it until it yields. A removal whose events were published
//! at enqueue sequences past the stamp came after the run. A removed
//! descendant reads as it was for the removal's own handlers too; the removed
//! root does for the handlers of what fires before it is unparented.
//! Everything else (engine code, a run that starts after the receipt, the
//! same thread after it yields) sees the committed world. The scheduler moves
//! a receipt's handlers ahead of the unstarted work no receipt queued
//! (`scheduler::requeue_behind_receipt`), so that work finds the removal done
//! and its handlers run.
use mlua::Lua;
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    rc::Rc,
};

struct Scope {
    /// The instances the removal took out, as `View::index` keys them.
    ids: Vec<Rc<str>>,
    /// A run whose stamp is before this enqueue sequence sees the roots
    /// under their parents (the root was unparented here).
    detach: u64,
    /// ...and the descendants under theirs (the removal's events were all
    /// published here).
    end: u64,
}

/// What one removal kept of an instance it took out.
struct Kept {
    /// The removal's scope, numbered as `View::first` numbers `scopes[0]`.
    scope: u64,
    /// The parent the instance had.
    parent: String,
    /// A removed root, not a descendant of one.
    root: bool,
}

struct Current {
    removed: Vec<(String, String, bool)>,
    detach: Option<u64>,
}

#[derive(Default)]
pub(crate) struct View {
    /// Oldest first: `end` grows.
    scopes: VecDeque<Scope>,
    /// The number of `scopes[0]`; scopes are numbered in the order they came.
    first: u64,
    /// Each removed instance's kept removals, oldest first. A run cut by VM
    /// preemption keeps every removal since it started (thousands in a busy
    /// game), and an old run reads `Parent` of an instance without one at
    /// the top of every ancestor walk: a lookup must not cost a pass over
    /// them all.
    index: HashMap<Rc<str>, Vec<Kept>>,
    current: Option<Current>,
    /// Instances the scopes hold.
    entries: usize,
    /// The enqueue sequence when the receipt being applied started...
    receipt_mark: u64,
    /// ...and the oldest run stamp then, once asked (`scheduler::oldest_stamp`;
    /// nothing runs while a receipt is applied).
    receipt_oldest: Option<Option<u64>>,
}

impl View {
    /// Forget the oldest removal.
    fn forget_oldest(&mut self) {
        let Some(scope) = self.scopes.pop_front() else { return };
        let number = self.first;
        self.first += 1;
        self.entries -= scope.ids.len();
        for id in &scope.ids {
            if let Some(kept) = self.index.get_mut(&**id) {
                let done = kept.partition_point(|kept| kept.scope <= number);
                kept.drain(..done);
                if kept.is_empty() {
                    self.index.remove(&**id);
                }
            }
        }
        if self.scopes.is_empty() {
            // Nothing is kept: give a busy stretch's memory back.
            self.index = HashMap::new();
            self.scopes = VecDeque::new();
        }
    }

    /// The parent `id` has for a run that started at `stamp`: the first
    /// removal of `id` after that decides (as its handlers saw it, for a run
    /// queued while it was published), None when there is none or it was
    /// unparented by then.
    fn parent(&self, stamp: u64, id: &str) -> Option<String> {
        let (kept, scope) = self.index.get(id)?.iter().find_map(|kept| {
            let scope = self.scopes.get(usize::try_from(kept.scope.checked_sub(self.first)?).ok()?)?;
            (stamp < scope.end).then_some((kept, scope))
        })?;
        (!kept.root || stamp < scope.detach).then(|| kept.parent.clone())
    }
}

type ViewRef = Rc<RefCell<View>>;

/// Removed instances kept at most; past it the oldest removals are forgotten
/// (a run that started before them sees them unparented).
const MAX_ENTRIES: usize = 1 << 18;

/// Installed with the signal hub, so a receipt never has to add app data
/// (which panics while any other app data is borrowed).
pub(crate) fn install(lua: &Lua) {
    if lua.app_data_ref::<ViewRef>().is_none() {
        lua.set_app_data::<ViewRef>(ViewRef::default());
    }
}

fn view(lua: &Lua) -> Option<ViewRef> {
    lua.app_data_ref::<ViewRef>().map(|view| view.clone())
}

/// Start publishing one received removal's events. `removed` is
/// `(id, parent it had, is a removed root)`.
pub(crate) fn begin(lua: &Lua, removed: Vec<(String, String, bool)>) {
    if super::scheduler::enqueue_mark(lua).is_none() {
        return;
    }
    let Some(view) = view(lua) else { return };
    view.borrow_mut().current = Some(Current { removed, detach: None });
}

/// The removal's root is being unparented now: handlers queued after this
/// see it without a parent.
pub(crate) fn detached(lua: &Lua) {
    let Some(view) = view(lua) else { return };
    let mut view = view.borrow_mut();
    if let Some(current) = view.current.as_mut().filter(|current| current.detach.is_none()) {
        current.detach = super::scheduler::enqueue_mark(lua);
    }
}

/// The removal's events are published: keep its old parents while a run
/// that can see them is running or queued.
pub(crate) fn finish(lua: &Lua) {
    let Some(view) = view(lua) else { return };
    let Some(current) = view.borrow_mut().current.take() else { return };
    let Some(end) = super::scheduler::enqueue_mark(lua) else { return };
    // What this receipt queued so far (its handlers) stamps before `end`.
    let mut view = view.borrow_mut();
    if end <= view.receipt_mark {
        let oldest = *view.receipt_oldest.get_or_insert_with(|| super::scheduler::oldest_stamp(lua));
        if oldest.is_none_or(|oldest| oldest >= end) {
            return;
        }
    }
    let view = &mut *view;
    let scope = view.first + view.scopes.len() as u64;
    let mut ids = Vec::with_capacity(current.removed.len());
    for (id, parent, root) in current.removed {
        let id = match view.index.get_key_value(id.as_str()) {
            Some((key, _)) => key.clone(),
            None => Rc::from(id),
        };
        view.index.entry(id.clone()).or_default().push(Kept { scope, parent, root });
        ids.push(id);
    }
    view.entries += ids.len();
    view.scopes.push_back(Scope { ids, detach: current.detach.unwrap_or(end).min(end), end });
    while view.entries > MAX_ENTRIES && view.scopes.len() > 1 {
        view.forget_oldest();
    }
}

/// A receipt starts: forget removals no run that is running or queued can see
/// any more.
pub(crate) fn prune(lua: &Lua) {
    let Some(view) = view(lua) else { return };
    let mut view = view.borrow_mut();
    // A receipt that failed while publishing never finished its removal.
    view.current = None;
    view.receipt_mark = super::scheduler::enqueue_mark(lua).unwrap_or(u64::MAX);
    view.receipt_oldest = None;
    if view.scopes.is_empty() {
        return;
    }
    let oldest = super::scheduler::oldest_stamp(lua);
    view.receipt_oldest = Some(oldest);
    while view.scopes.front().is_some_and(|scope| oldest.is_none_or(|oldest| oldest >= scope.end)) {
        view.forget_oldest();
    }
}

/// The parent `id` had when a received removal took it out, if the running
/// script should still see it there.
pub(crate) fn parent_of(lua: &Lua, id: &str) -> Option<String> {
    viewer(lua)?.parent(id)
}

/// The old parents the running script sees, for walks up the hierarchy.
pub(crate) struct Viewer {
    view: ViewRef,
    stamp: u64,
}

impl Viewer {
    pub(crate) fn parent(&self, id: &str) -> Option<String> {
        self.view.try_borrow().ok()?.parent(self.stamp, id)
    }
}

/// None when the running script sees no old parents, which is almost always.
pub(crate) fn viewer(lua: &Lua) -> Option<Viewer> {
    let view = view(lua)?;
    let newest = view.try_borrow().ok()?.scopes.back()?.end;
    let stamp = super::scheduler::run_stamp(lua)?;
    (stamp < newest).then_some(Viewer { view, stamp })
}

#[cfg(test)]
pub(crate) fn scope_count(lua: &Lua) -> usize {
    lua.app_data_ref::<ViewRef>().map_or(0, |view| view.borrow().scopes.len())
}

/// The kept removals of instances, as the index holds them, and as the scopes
/// count them: the two always agree.
#[cfg(test)]
pub(crate) fn kept_count(lua: &Lua) -> (usize, usize) {
    lua.app_data_ref::<ViewRef>().map_or((0, 0), |view| {
        let view = view.borrow();
        (view.index.values().map(Vec::len).sum(), view.entries)
    })
}
