//! A Model's PrimaryPart once its part leaves the model.
//!
//! Read on a real 0.751 client (Crossroads, 29 Dec 2026, probes ap1, pp2,
//! pp3 and pp4 in relcheck/engine-sweep/new/oracle):
//! - when the PrimaryPart (or a folder holding it) is reparented out of the
//!   model, or destroyed, the model's PrimaryPart reads nil at once, before
//!   any frame, and stays nil when the part is put back; its WorldPivot is
//!   left where the part's pivot (CFrame * PivotOffset) was at that moment
//!   (a WorldPivot set before is replaced); the WorldPivot then the
//!   PrimaryPart signal fire, between DescendantRemoving and ChildRemoved,
//!   and no Changed (probes pv1, pv2, pv3 in relcheck/engine-sweep/ppv);
//! - a part outside the model can be assigned, and reads back. GetPivot,
//!   PivotTo, MoveTo, ScaleTo and Get/SetPrimaryPartCFrame then work from it
//!   (PivotTo moves the model's own parts only). Reading the model's
//!   WorldPivot, or GetBoundingBox / GetExtentsSize, drops such a
//!   PrimaryPart (it reads nil after, with no Changed) without touching the
//!   WorldPivot; SetPrimaryPartCFrame moves it to the target with the
//!   model's parts; a destroyed outside part stays the PrimaryPart;
//! - moving the part within the model, or moving the whole model, keeps it.
use super::*;

/// The part a model's PrimaryPart names as stored: one outside the model,
/// destroyed or not received yet included.
fn stored(ctx: &WorldRef, model: &str) -> Option<String> {
    let value = world::get_property(ctx, model, "PrimaryPart").ok()?;
    value.get("$ref")?.as_str().map(str::to_owned)
}

/// Whether `id` is `ancestor` or below it.
fn within(ctx: &WorldRef, id: &str, ancestor: &str) -> bool {
    let w = ctx.borrow();
    let mut current = id.to_owned();
    for _ in 0..4096 {
        if current == ancestor {
            return true;
        }
        match w.nodes.live_parent(&current) {
            Some(parent) => current = parent,
            None => return false,
        }
    }
    false
}

/// A PrimaryPart about to leave its model: the model, the part, and the
/// part's pivot before it goes.
pub(crate) struct Leaving(Vec<(String, String, Frame)>);

/// Before `moved` goes to `new_parent` (`None` with `destroying`: it is
/// destroyed), the ancestor models whose PrimaryPart is `moved` or below it
/// and that it leaves.
pub(crate) fn before_removal(ctx: &WorldRef, moved: &str, new_parent: Option<&str>) -> Leaving {
    let mut out = Vec::new();
    let models = {
        let w = ctx.borrow();
        // A write the setter refuses (a locked Parent, an unknown parent)
        // leaves the PrimaryPart alone; a move under itself ends below at the
        // models it is already in.
        if !w.nodes.is_live(moved)
            || w.nodes.parent_locked(moved)
            || new_parent.is_some_and(|parent| !w.nodes.contains_key(parent))
        {
            return Leaving(out);
        }
        // The models above `moved` (most reparents have none but Workspace).
        let mut models = Vec::new();
        let mut cursor = w.nodes.live_parent_str(moved);
        let mut depth = 0;
        while let Some(id) = cursor {
            depth += 1;
            if depth > 4096 {
                break;
            }
            if w.nodes.class_name(&id).is_some_and(|c| c != "Workspace" && world::class_is_a(c, "Model")) {
                models.push(id.to_string());
            }
            cursor = w.nodes.live_parent_str(&id);
        }
        if models.is_empty() {
            return Leaving(out);
        }
        // A model that also holds the new parent keeps the part, and so does
        // every model above it.
        let mut cursor = new_parent.map(str::to_owned);
        let mut depth = 0;
        while let Some(id) = cursor {
            depth += 1;
            if depth > 4096 {
                break;
            }
            if let Some(at) = models.iter().position(|m| *m == id) {
                models.truncate(at);
                break;
            }
            cursor = w.nodes.live_parent(&id);
        }
        models
    };
    for model in models {
        let Some(part) = stored(ctx, &model) else { continue };
        if !ctx.borrow().nodes.is_live(&part) || !within(ctx, &part, moved) {
            continue;
        }
        let Ok(pivot) = frame(ctx, &part, "CFrame").and_then(|cf| cf.mul(frame(ctx, &part, "PivotOffset")?)) else {
            continue;
        };
        out.push((model, part, pivot));
    }
    Leaving(out)
}

/// A move or destroy whose PrimaryPart clears are still to be made.
struct Pending {
    token: u64,
    moved: String,
    leaving: Leaving,
    pivot_too: bool,
}

thread_local! {
    /// Innermost last: a handler a move runs may move something else.
    static PENDING: std::cell::RefCell<Vec<Pending>> = const { std::cell::RefCell::new(Vec::new()) };
    static NEXT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The clears `note` keeps for one move or destroy; dropped (an error cut the
/// move short) it forgets them.
pub(crate) struct Noted(Option<u64>);

impl Drop for Noted {
    fn drop(&mut self) {
        if let Some(token) = self.0 {
            PENDING.with(|pending| pending.borrow_mut().retain(|p| p.token != token));
        }
    }
}

/// Keep `leaving` for the move (or destroy, `pivot_too` false for one the
/// engine makes for the server) of `moved`: `at_unparent` makes the clears
/// where a real client makes them, `finish` if the move published nothing.
pub(crate) fn note(moved: &str, leaving: Leaving, pivot_too: bool) -> Noted {
    if leaving.0.is_empty() {
        return Noted(None);
    }
    let token = NEXT.with(|next| {
        next.set(next.get().wrapping_add(1));
        next.get()
    });
    PENDING.with(|pending| pending.borrow_mut().push(Pending { token, moved: moved.to_owned(), leaving, pivot_too }));
    Noted(Some(token))
}

/// `moved` has just left its parent, after its DescendantRemoving and before
/// its ChildRemoved and AncestryChanged: each model it took its PrimaryPart
/// from clears it here (real 0.751 client, probe pv2: DescendantRemoving,
/// WorldPivot, PrimaryPart, ChildRemoved, AncestryChanged, Parent; after
/// Destroying for a Destroy).
pub(crate) fn at_unparent(lua: &Lua, ctx: &WorldRef, moved: &str) -> mlua::Result<()> {
    let taken = PENDING.with(|pending| {
        let mut pending = pending.borrow_mut();
        if pending.is_empty() {
            return None;
        }
        let at = pending.iter().rposition(|p| p.moved == moved)?;
        Some(pending.remove(at))
    });
    match taken {
        Some(p) => clear(lua, ctx, p.leaving, p.pivot_too),
        None => Ok(()),
    }
}

/// After the move or destroy: the clears `at_unparent` did not make.
pub(crate) fn finish(lua: &Lua, ctx: &WorldRef, mut noted: Noted) -> mlua::Result<()> {
    let Some(token) = noted.0.take() else { return Ok(()) };
    let taken = PENDING.with(|pending| {
        let mut pending = pending.borrow_mut();
        let at = pending.iter().position(|p| p.token == token)?;
        Some(pending.remove(at))
    });
    match taken {
        Some(p) => clear(lua, ctx, p.leaving, p.pivot_too),
        None => Ok(()),
    }
}

/// Clear each model's PrimaryPart that left it, leaving its WorldPivot at the
/// part's last pivot (with `pivot_too`). Like the real client's clear, this
/// fires the WorldPivot signal (even when the pivot was already there) and
/// then the PrimaryPart signal, and no Changed (probes pv2 h6, pv3 i1 i3).
fn clear(lua: &Lua, ctx: &WorldRef, leaving: Leaving, pivot_too: bool) -> mlua::Result<()> {
    for (model, part, pivot) in leaving.0 {
        if !ctx.borrow().nodes.is_live(&model) || stored(ctx, &model).as_deref() != Some(part.as_str()) {
            continue;
        }
        if ctx.borrow().nodes.is_live(&part) && within(ctx, &part, &model) {
            continue;
        }
        if pivot_too {
            super::engine_world_pivot(lua, ctx, &model, pivot)?;
        }
        world::without_changed(&model, "PrimaryPart", || {
            world::set_property(lua, ctx, &model, "PrimaryPart", Json::Null)
        })?;
    }
    Ok(())
}

/// Reading WorldPivot (or the model's bounds) drops a PrimaryPart that is not
/// in the model; one that has not been received yet is left to arrive.
pub(crate) fn drop_outside(lua: &Lua, ctx: &WorldRef, model: &str) -> mlua::Result<()> {
    if !ctx.borrow().nodes.is_live(model) {
        return Ok(());
    }
    let Some(part) = stored(ctx, model) else { return Ok(()) };
    if !ctx.borrow().nodes.contains_key(&part) {
        return Ok(());
    }
    if ctx.borrow().nodes.is_live(&part) && within(ctx, &part, model) {
        return Ok(());
    }
    // Silently: no Changed (probe pp4 f9).
    let _ = lua;
    world::set_engine_property(ctx, model, "PrimaryPart", Json::Null, None)
}
