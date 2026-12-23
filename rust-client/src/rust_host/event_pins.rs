//! Instances a received server event hands its handlers stay in the DataModel
//! until those handlers have started.
//!
//! A real 0.751 client reads a replication packet in order and, in an
//! Immediate place (`Workspace.SignalBehavior` Default or Immediate), runs an
//! event's handlers (OnClientEvent and the rest) as it reads the event item,
//! before it reads what follows. A handler therefore finds an Instance it was
//! handed as it was at that point: alive, under its parent, with its children,
//! even when the server destroys it right after firing (Arsenal fires
//! `Interpolate` with a fresh rocket and removes the rocket two items, or a
//! few packets, later; its handler reads `rocket.Speed.Value`).
//!
//! Rove applies a whole received batch before it fires the batch's events and
//! runs the handlers at the next scheduler step. Running them earlier (between
//! the items of a batch) gives them server models whose children the same
//! batch has not applied yet (Jailbreak trains: "Base is not a valid member of
//! Model"), so the handlers keep their place and the removal waits instead:
//! a received removal of an Instance a fired event still holds for a handler
//! that has not started yet (or of a descendant of one) is taken out of its
//! batch and applied, with its usual signals, once the scheduler has run every
//! handler that batch's events queued to its first yield or end (the
//! scheduler step after the batch, normally). Everything else in the
//! batch applies as before, and a later item that touches the held Instance
//! again (the server re-parenting it back) applies the held removal first.
//! Deferred places are unchanged.
use mlua::Lua;
use serde_json::{json, Value as Json};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
    time::{Duration, Instant},
};

use super::world::{self, WorldRef};

/// A removal is held at most this long, whether or not its handlers ran. A
/// busy place can leave queued handlers waiting for seconds (Arsenal under
/// load: several), and a removal applied before they start is what this
/// module prevents; the bound only keeps a stalled scheduler from holding
/// removals for good.
const MAX_HOLD: Duration = Duration::from_secs(10);
/// At most this many events wait on their handlers; past it the oldest goes.
const MAX_HOLDS: usize = 1024;
/// Parent links walked to see whether a removed Instance is inside a pinned one.
const MAX_DEPTH: usize = 256;

struct Hold {
    /// Instances the batch's events handed their handlers.
    ids: HashSet<String>,
    /// The scheduler sequence range those handlers were queued in.
    queued: (u64, u64),
    /// Removals waiting for those handlers: `(sequence, kind, id)`.
    removals: Vec<(u64, String, String)>,
    since: Instant,
}

#[derive(Default)]
pub(crate) struct Pins {
    holds: Vec<Hold>,
}

type PinsRef = Rc<RefCell<Pins>>;

/// Installed with the signal hub, before any receipt.
pub(crate) fn install(lua: &Lua) {
    if lua.app_data_ref::<PinsRef>().is_none() {
        lua.set_app_data::<PinsRef>(PinsRef::default());
    }
}

fn pins(lua: &Lua) -> Option<PinsRef> {
    lua.app_data_ref::<PinsRef>().map(|pins| pins.clone())
}

/// What `before_receive` kept from a batch for `after_events`.
#[derive(Default)]
pub(crate) struct Ticket {
    /// Instances this batch's events hand their handlers.
    pinned: HashSet<String>,
    /// Removals this batch's own events hold.
    removals: Vec<(u64, String, String)>,
}

/// Every `$ref` id in `value`.
fn collect_refs(value: &Json, out: &mut HashSet<String>) {
    match value {
        Json::Object(map) if map.len() == 1 && map.contains_key("$ref") => {
            if let Some(id) = map.get("$ref").and_then(Json::as_str) {
                out.insert(id.to_owned());
            }
        }
        Json::Array(items) => items.iter().for_each(|item| collect_refs(item, out)),
        Json::Object(map) => map.values().for_each(|item| collect_refs(item, out)),
        _ => {}
    }
}

fn kind(action: &Json) -> Option<&str> {
    action.get("kind").and_then(Json::as_str)
}

fn is_removal(action: &Json) -> bool {
    matches!(kind(action), Some("remove" | "destroy"))
}

/// The ids a removal names.
fn removal_roots(action: &Json) -> Vec<&str> {
    if let Some(id) = action.get("id").and_then(Json::as_str) {
        return vec![id];
    }
    action.get("ids").and_then(Json::as_array).map_or_else(Vec::new, |ids| {
        ids.iter().filter_map(Json::as_str).collect()
    })
}

/// The Instance a non-event, non-removal action writes.
fn touched(action: &Json) -> Option<&str> {
    action.get("id").and_then(Json::as_str)
        .or_else(|| action.get("node").and_then(|node| node.get("id")).and_then(Json::as_str))
}

/// Before applying `delta`: apply the held removals that are due (their
/// handlers have started, or `delta` writes what they hold), then hold this
/// batch's removals of pinned Instances. Returns the batch to apply when it
/// differs from `delta`, and what `after_events` needs.
pub(crate) fn before_receive(lua: &Lua, ctx: &WorldRef, delta: &Json) -> mlua::Result<(Option<Json>, Ticket)> {
    let Some(actions) = delta.get("actions").and_then(Json::as_array) else {
        return Ok((None, Ticket::default()));
    };
    release(lua, ctx, Some(actions))?;
    let mut ticket = Ticket::default();
    if !super::immediate_signals::signal_behavior(ctx).immediate() {
        return Ok((None, ticket));
    }
    let previous = ctx.borrow().sequence;
    let fresh = |action: &Json| action.get("sequence").and_then(Json::as_u64).is_some_and(|s| s > previous);
    let pins = pins(lua);
    // The Instances earlier events still hold, per hold.
    let earlier: Vec<HashSet<String>> = pins.as_ref().map(|pins| {
        pins.borrow().holds.iter().map(|hold| hold.ids.clone()).collect()
    }).unwrap_or_default();
    let has_events = actions.iter().any(|a| kind(a) == Some("event") && fresh(a));
    if (!has_events && earlier.is_empty()) || !actions.iter().any(|a| is_removal(a) && fresh(a)) {
        // Nothing to hold; only note what this batch's events pin.
        for action in actions.iter().filter(|a| kind(a) == Some("event") && fresh(a)) {
            if let Some(arguments) = action.get("arguments") {
                collect_refs(arguments, &mut ticket.pinned);
            }
        }
        return Ok((None, ticket));
    }
    // Where each Instance this batch writes is last written, and the parents
    // its creates give (for removals inside a pinned Instance).
    let mut last_touch = HashMap::<&str, usize>::new();
    let mut created_parent = HashMap::<&str, &str>::new();
    for (index, action) in actions.iter().enumerate() {
        if kind(action) == Some("event") || is_removal(action) || !fresh(action) {
            continue;
        }
        if let Some(id) = touched(action) {
            last_touch.insert(id, index);
            if kind(action) == Some("create") {
                if let Some(parent) = action["node"].get("parent")
                    .and_then(|v| v.as_str().or_else(|| v["$ref"].as_str()))
                {
                    created_parent.insert(id, parent);
                }
            }
        }
    }
    let mut out = Vec::with_capacity(actions.len());
    // Removals for an earlier hold: (its index, removal).
    let mut for_earlier = Vec::new();
    let mut changed = false;
    {
        let world = ctx.borrow();
        // Whether `id` is one of `set` or inside one (by this batch's creates,
        // else the world's parents).
        let inside = |set: &HashSet<String>, id: &str| -> bool {
            if set.is_empty() {
                return false;
            }
            let mut current = id.to_owned();
            for _ in 0..MAX_DEPTH {
                if set.contains(&current) {
                    return true;
                }
                current = match created_parent.get(current.as_str()) {
                    Some(parent) => (*parent).to_owned(),
                    None => match world.nodes.live_parent_str(&current) {
                        Some(parent) => parent.into_owned(),
                        None => return false,
                    },
                };
            }
            false
        };
        for (index, action) in actions.iter().enumerate() {
            if !fresh(action) {
                out.push(action.clone());
                continue;
            }
            if kind(action) == Some("event") {
                if let Some(arguments) = action.get("arguments") {
                    collect_refs(arguments, &mut ticket.pinned);
                }
                out.push(action.clone());
                continue;
            }
            if !is_removal(action) || (ticket.pinned.is_empty() && earlier.is_empty()) {
                out.push(action.clone());
                continue;
            }
            let sequence = action["sequence"].as_u64().unwrap_or(0);
            let action_kind = kind(action).unwrap_or("remove");
            let mut keep = Vec::new();
            let mut held_any = false;
            for id in removal_roots(action) {
                // Written again later in this batch (parented back): as sent.
                let again = last_touch.get(id).is_some_and(|&last| last > index);
                let known = world.nodes.is_live(id) || created_parent.contains_key(id);
                if known && !again {
                    let removal = (sequence, action_kind.to_owned(), id.to_owned());
                    if inside(&ticket.pinned, id) {
                        ticket.removals.push(removal);
                        held_any = true;
                        continue;
                    }
                    if let Some(hold) = earlier.iter().rposition(|ids| inside(ids, id)) {
                        for_earlier.push((hold, removal));
                        held_any = true;
                        continue;
                    }
                }
                keep.push(id);
            }
            if !held_any {
                out.push(action.clone());
                continue;
            }
            changed = true;
            if !keep.is_empty() {
                let mut rest = action.clone();
                if let Some(map) = rest.as_object_mut() {
                    map.remove("id");
                    map.insert("ids".into(), json!(keep));
                }
                out.push(rest);
            }
        }
    }
    if !changed {
        return Ok((None, ticket));
    }
    if let Some(pins) = pins {
        let mut pins = pins.borrow_mut();
        for (hold, removal) in for_earlier {
            pins.holds[hold].removals.push(removal);
        }
    }
    let mut stripped = delta.clone();
    stripped["actions"] = Json::Array(out);
    Ok((Some(stripped), ticket))
}

/// After this batch's events were fired (`mark` was the scheduler's enqueue
/// mark right before): keep what they pin until the handlers they queued
/// have started; with none queued, apply this batch's held removals now.
pub(crate) fn after_events(lua: &Lua, ctx: &WorldRef, ticket: Ticket, mark: Option<u64>) -> mlua::Result<()> {
    if ticket.pinned.is_empty() && ticket.removals.is_empty() {
        return Ok(());
    }
    let end = super::scheduler::enqueue_mark(lua);
    let (Some(pins), Some(mark), Some(end)) = (pins(lua), mark, end) else {
        return replay(lua, ctx, ticket.removals);
    };
    if !super::scheduler::queued_between(lua, mark, end) {
        return replay(lua, ctx, ticket.removals);
    }
    let overflow = {
        let mut pins = pins.borrow_mut();
        pins.holds.push(Hold { ids: ticket.pinned, queued: (mark, end), removals: ticket.removals, since: Instant::now() });
        let extra = pins.holds.len().saturating_sub(MAX_HOLDS);
        pins.holds.drain(..extra).flat_map(|hold| hold.removals).collect::<Vec<_>>()
    };
    replay(lua, ctx, overflow)
}

/// Apply the held removals whose handlers have all started (call after the
/// scheduler ran handlers).
pub(crate) fn release_due(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    release(lua, ctx, None)
}

fn release(lua: &Lua, ctx: &WorldRef, incoming: Option<&[Json]>) -> mlua::Result<()> {
    let Some(pins) = pins(lua) else { return Ok(()) };
    if pins.borrow().holds.is_empty() {
        return Ok(());
    }
    let touched_ids: HashSet<&str> = incoming.into_iter().flatten()
        .filter(|a| kind(a) != Some("event") && !is_removal(a))
        .filter_map(touched)
        .collect();
    let holds = std::mem::take(&mut pins.borrow_mut().holds);
    let mut due = Vec::new();
    let mut kept = Vec::with_capacity(holds.len());
    for mut hold in holds {
        let (mark, end) = hold.queued;
        if !super::scheduler::queued_between(lua, mark, end) || hold.since.elapsed() >= MAX_HOLD {
            due.append(&mut hold.removals);
            continue;
        }
        if !touched_ids.is_empty() {
            let (now, later): (Vec<_>, Vec<_>) = hold.removals.into_iter()
                .partition(|(_, _, id)| touched_ids.contains(id.as_str()));
            due.extend(now);
            hold.removals = later;
        }
        kept.push(hold);
    }
    {
        let mut pins = pins.borrow_mut();
        kept.append(&mut pins.holds);
        pins.holds = kept;
    }
    replay(lua, ctx, due)
}

/// Apply held removals as the received removals they were, in their order.
/// The world has moved past their sequence numbers since, so it is read back
/// to just before the oldest for the apply and then restored.
fn replay(lua: &Lua, ctx: &WorldRef, removals: Vec<(u64, String, String)>) -> mlua::Result<()> {
    if removals.is_empty() {
        return Ok(());
    }
    let mut by_sequence = BTreeMap::<u64, (String, Vec<String>)>::new();
    {
        let world = ctx.borrow();
        for (sequence, action_kind, id) in removals {
            if !world.nodes.is_live(&id) {
                continue;
            }
            let entry = by_sequence.entry(sequence).or_insert_with(|| (action_kind, Vec::new()));
            if !entry.1.contains(&id) {
                entry.1.push(id);
            }
        }
    }
    let Some(&first) = by_sequence.keys().next() else { return Ok(()) };
    let saved = ctx.borrow().sequence;
    if first == 0 || first > saved {
        return Ok(());
    }
    let actions: Vec<Json> = by_sequence.into_iter()
        .map(|(sequence, (action_kind, ids))| json!({"kind":action_kind,"sequence":sequence,"ids":ids}))
        .collect();
    let delta = json!({"version":1,"delta":true,"sequence":saved,"actions":actions});
    ctx.borrow_mut().sequence = first - 1;
    let result = world::apply_delta_with_lua(lua, ctx, &delta, None);
    ctx.borrow_mut().sequence = saved;
    result?;
    super::remotes::cleanup_destroyed_instances(lua, ctx).map(|_| ())
}

#[cfg(test)]
pub(crate) fn held_count(lua: &Lua) -> usize {
    pins(lua).map_or(0, |pins| pins.borrow().holds.iter().map(|hold| hold.removals.len()).sum())
}
