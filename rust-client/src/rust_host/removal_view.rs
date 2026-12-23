//! What the handlers of a received removal see of the removed instances.
//!
//! A real client takes a replicated instance out of the DataModel by
//! unparenting it. PlayerRemoving, CollectionService's instance-removed
//! signal, Destroying and DescendantRemoving run before the parent changes,
//! and ChildRemoved and AncestryChanged right after it, all Immediate
//! (`Workspace.SignalBehavior` Default is Immediate on 0.751) and all while
//! every descendant is still under its own parent; only afterwards does
//! Destroy take the descendants apart. A tag-removed handler that walks
//! `item.Parent.Parent` of a removed tagged item (Jailbreak's InventoryItem
//! binder, for an item taken away or one in a leaving Player) finds its
//! folder and owner.
//!
//! Rove commits a receipt before it publishes the receipt's events and runs
//! the handlers at the next scheduler step, when those parents are gone. This
//! keeps each removal's old parents for the handlers that removal queued:
//! while one runs, before its first yield, `Parent` of a removed descendant
//! reads as it was, and so does the removed root's for a handler of an event
//! that fires before the root is unparented. Everything else (engine code,
//! other threads, the same handler after it yields) sees the committed world.
use mlua::{Lua, Thread};
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
};

struct Scope {
    /// Descendants: seen by every handler the removal queued.
    parents: HashMap<String, String>,
    threads: Vec<(Thread, u64)>,
    /// Removed roots: seen only by handlers of what fires before the root
    /// is unparented (PlayerRemoving, the tag-removed signal, Destroying,
    /// DescendantRemoving), not by ChildRemoved, AncestryChanged or Changed.
    roots: HashMap<String, String>,
    before_detach: Vec<(Thread, u64)>,
}

struct Current {
    parents: HashMap<String, String>,
    roots: HashMap<String, String>,
    mark: u64,
    detach: Option<u64>,
}

#[derive(Default)]
pub(crate) struct View {
    scopes: Vec<Scope>,
    current: Option<Current>,
}

type ViewRef = Rc<RefCell<View>>;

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

/// Start collecting the handlers that one received removal is about to
/// queue. `removed` is `(id, parent it had, is a removed root)`.
pub(crate) fn begin(lua: &Lua, removed: Vec<(String, String, bool)>) {
    let Some(mark) = super::scheduler::enqueue_mark(lua) else { return };
    let (mut parents, mut roots) = (HashMap::new(), HashMap::new());
    for (id, parent, root) in removed {
        if root { roots.insert(id, parent); } else { parents.insert(id, parent); }
    }
    let Some(view) = view(lua) else { return };
    view.borrow_mut().current = Some(Current { parents, roots, mark, detach: None });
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

/// The removal's events are published: keep what its handlers should see,
/// or nothing when it queued none.
pub(crate) fn finish(lua: &Lua) {
    let Some(view) = view(lua) else { return };
    let Some(current) = view.borrow_mut().current.take() else { return };
    let threads = super::scheduler::first_runs_since(lua, current.mark);
    if threads.is_empty() {
        return;
    }
    let before_detach = match current.detach {
        Some(detach) => super::scheduler::first_runs_between(lua, current.mark, detach),
        None => threads.clone(),
    };
    view.borrow_mut().scopes.push(Scope {
        parents: current.parents,
        threads,
        roots: current.roots,
        before_detach,
    });
}

/// Forget scopes whose handlers have all run past their first yield.
pub(crate) fn prune(lua: &Lua) {
    let Some(view) = view(lua) else { return };
    // A receipt that failed while publishing never finished its removal.
    view.borrow_mut().current = None;
    if view.borrow().scopes.is_empty() {
        return;
    }
    let mut scopes = std::mem::take(&mut view.borrow_mut().scopes);
    scopes.retain(|scope| super::scheduler::first_run_pending(lua, &scope.threads));
    let mut current = view.borrow_mut();
    scopes.append(&mut current.scopes);
    current.scopes = scopes;
}

/// The parent `id` had when a received removal took it out, if the running
/// thread is a handler that removal queued that should still see it there
/// and has not yielded since.
pub(crate) fn parent_of(lua: &Lua, id: &str) -> Option<String> {
    let view = view(lua)?;
    let view = view.try_borrow().ok()?;
    view.scopes.iter().rev().find_map(|scope| {
        if let Some(parent) = scope.parents.get(id) {
            return super::scheduler::first_run_in_progress(lua, &scope.threads).then(|| parent.clone());
        }
        let parent = scope.roots.get(id)?;
        super::scheduler::first_run_in_progress(lua, &scope.before_detach).then(|| parent.clone())
    })
}

/// Every old parent the running thread should still see (as `parent_of`
/// gives them), for walks up the hierarchy; None when there is none, which is
/// almost always.
pub(crate) fn visible(lua: &Lua) -> Option<HashMap<String, String>> {
    let view = view(lua)?;
    let view = view.try_borrow().ok()?;
    if view.scopes.is_empty() {
        return None;
    }
    let mut seen = HashMap::new();
    // Oldest first, so a later scope's entry wins, as in `parent_of`.
    for scope in &view.scopes {
        if super::scheduler::first_run_in_progress(lua, &scope.threads) {
            seen.extend(scope.parents.iter().map(|(id, parent)| (id.clone(), parent.clone())));
        }
        if super::scheduler::first_run_in_progress(lua, &scope.before_detach) {
            seen.extend(scope.roots.iter().map(|(id, parent)| (id.clone(), parent.clone())));
        }
    }
    (!seen.is_empty()).then_some(seen)
}

#[cfg(test)]
pub(crate) fn scope_count(lua: &Lua) -> usize {
    lua.app_data_ref::<ViewRef>().map_or(0, |view| view.borrow().scopes.len())
}
