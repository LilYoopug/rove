//! A Model's PrimaryPart once its part leaves the model.
//!
//! Read on a real 0.751 client (Crossroads, 29 Dec 2026, probes ap1, pp2,
//! pp3 and pp4 in relcheck/engine-sweep/new/oracle):
//! - when the PrimaryPart (or a folder holding it) is reparented out of the
//!   model, or destroyed, the model's PrimaryPart reads nil at once, before
//!   any frame, and stays nil when the part is put back; its WorldPivot is
//!   left where the part's pivot (CFrame * PivotOffset) was at that moment
//!   (a WorldPivot set before is replaced); Changed fires for both;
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
        if !w.nodes.is_live(moved) {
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

/// After the move or destroy: clear each model's PrimaryPart that left it,
/// leaving its WorldPivot at the part's last pivot (with `pivot_too`).
pub(crate) fn after_removal(lua: &Lua, ctx: &WorldRef, leaving: Leaving, pivot_too: bool) -> mlua::Result<()> {
    for (model, part, pivot) in leaving.0 {
        if !ctx.borrow().nodes.is_live(&model) || stored(ctx, &model).as_deref() != Some(part.as_str()) {
            continue;
        }
        if ctx.borrow().nodes.is_live(&part) && within(ctx, &part, &model) {
            continue;
        }
        world::set_property(lua, ctx, &model, "PrimaryPart", Json::Null)?;
        if pivot_too {
            write_world_pivot(lua, ctx, &model, pivot)?;
        }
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
