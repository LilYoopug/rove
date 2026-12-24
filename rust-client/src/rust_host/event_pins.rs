//! Instances a received server event hands its handlers stay in the DataModel
//! until those handlers have started, when the server destroys them right
//! after firing.
//!
//! A real 0.751 client reads a replication packet in order and, in an
//! Immediate place (`Workspace.SignalBehavior` Default or Immediate), runs an
//! event's handlers (OnClientEvent and the rest) as it reads the event item,
//! before it reads what follows. A handler therefore finds an Instance it was
//! handed as it was at that point: alive, under its parent, with its children,
//! even when the server destroys it right after firing (Arsenal fires
//! `Interpolate` with a fresh rocket and removes the rocket and each of its
//! children two items, or a few packets, later; its handler reads
//! `rocket.Speed.Value`).
//!
//! Rove applies a whole received batch before it fires the batch's events and
//! runs the handlers at the next scheduler step. Running them earlier (between
//! the items of a batch) gives them server models whose children the same
//! batch has not applied yet (Jailbreak trains: "Base is not a valid member of
//! Model"), so the handlers keep their place and the removal waits instead. A
//! received removal of an Instance that an event a script hears (a connection
//! or a waiter) handed over before it, in the same batch or an earlier one
//! whose handlers have not started yet, is taken out of its batch; so is the
//! removal of anything inside such an Instance while the Instance's own
//! removal waits. They apply, with their usual signals, once the scheduler has
//! run every handler those events queued to its first yield or end (the
//! scheduler step after the batch, normally), or once `MAX_HOLD` has run out
//! and `MIN_HOLD_STEPS` scheduler steps have ended. Removals inside a handed
//! Instance that itself stays (a character, a map, Workspace) apply with their
//! batch, as do removals of Instances only listener-less events carried. A
//! later item that touches a held Instance again (the server re-parenting it
//! back) applies its held removal first. Deferred places are unchanged.
//!
//! A received Instance that joins a CollectionService tag is handed over the
//! same way: the client runs `GetInstanceAddedSignal(tag)` handlers as it
//! reads the item that added it, so they find it alive with its children
//! even when the server unparents it later in the same packet (Jailbreak
//! sends a new DuffelBag BoolValue with its 13 children and removes the bag
//! a few items later; the binder's `DuffelBag.new` waits for its `Owner`
//! child). A create or tag write that such a connection hears pins the
//! Instance like a heard event's argument, from the start of its batch.
use mlua::Lua;
use serde_json::{json, Value as Json};
use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
    time::{Duration, Instant},
};

use super::world::{self, WorldRef};
use crate::engine_world_view::SharedProjectedWorldView;

/// A removal is held at most this long (and `MIN_HOLD_STEPS`), whether or not
/// its handlers ran. A busy place can leave queued handlers waiting for
/// seconds (Arsenal under load: several), and a removal applied before they
/// start is what this module prevents; the bound only keeps a stalled
/// scheduler from holding removals for good.
const MAX_HOLD: Duration = Duration::from_secs(10);
/// Scheduler steps that end before a hold can run out. A game script's run
/// between yields is never cut, so one step can outlast `MAX_HOLD` by itself
/// (Rove runs some of Jailbreak's scripts for 10 to 20 s without a yield): the
/// handlers queued behind such a run have not had their turn yet, and the step
/// after it starts them.
const MIN_HOLD_STEPS: u64 = 2;
/// At most this many events wait on their handlers; past it the oldest goes.
const MAX_HOLDS: usize = 1024;
/// Parent links walked to see whether a removed Instance is inside a pinned one.
const MAX_DEPTH: usize = 256;

/// A held removal: `(sequence, kind, id)`.
type Removal = (u64, String, String);

struct Hold {
    /// Instances the batch's heard events handed their handlers.
    ids: HashSet<String>,
    /// The scheduler sequence range those handlers were queued in.
    queued: (u64, u64),
    /// Removals waiting for those handlers.
    removals: Vec<Removal>,
    since: Instant,
    /// `Pins::steps` when it began.
    step: u64,
}

#[derive(Default)]
pub(crate) struct Pins {
    holds: Vec<Hold>,
    /// Scheduler steps ended so far (`release_due` calls).
    steps: u64,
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
    /// Instances this batch's heard events hand their handlers.
    pinned: HashSet<String>,
    /// Removals this batch's own events hold.
    removals: Vec<Removal>,
    /// Removals that wait for an earlier hold (by index), added to it once
    /// the batch is in the world.
    earlier: Vec<(usize, Removal)>,
    /// The scheduler's enqueue mark before the batch was applied, when one of
    /// its creates or tag writes pins an Instance: their tag handlers are
    /// queued while the batch applies, before its server events fire.
    applied_from: Option<u64>,
}

/// Where a held removal waits: an earlier hold, or this batch's. Later is
/// greater: waiting for the later of two holds waits for both.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Slot {
    Earlier(usize),
    Batch,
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

/// The Instances an event action hands a script: none unless a script
/// connection or waiter hears it (a listener-less RemoteEvent keeps its event
/// for a later connection; nothing runs now).
fn heard_refs(lua: &Lua, ctx: &WorldRef, action: &Json) -> Option<HashSet<String>> {
    let mut refs = HashSet::new();
    collect_refs(action.get("arguments")?, &mut refs);
    if refs.is_empty() {
        return None;
    }
    let id = action.get("id").and_then(Json::as_str)?;
    let name = action.get("name").and_then(Json::as_str)?;
    super::signals::has_receivers(lua, ctx, id, name).unwrap_or(true).then_some(refs)
}

/// Which CollectionService tags have an added-signal connection or waiter,
/// asked once per tag and batch.
struct TagListeners {
    service: Option<String>,
    known: HashMap<String, bool>,
}

impl TagListeners {
    fn new(ctx: &WorldRef) -> Self {
        Self { service: ctx.borrow().services.get("CollectionService").cloned(), known: HashMap::new() }
    }

    fn hears(&mut self, lua: &Lua, ctx: &WorldRef, tag: &str) -> bool {
        let Some(service) = self.service.as_deref() else { return false };
        if let Some(&known) = self.known.get(tag) {
            return known;
        }
        let key = format!("tag-added:{tag}");
        let heard = super::signals::has_receivers(lua, ctx, service, &key).unwrap_or(true);
        self.known.insert(tag.to_owned(), heard);
        heard
    }

    /// The Instance a create or tag write hands a tag's added handlers: the
    /// one it writes, when a script listens for one of the tags it gives.
    fn heard(
        &mut self,
        lua: &Lua,
        ctx: &WorldRef,
        action: &Json,
        shared: Option<&SharedProjectedWorldView>,
    ) -> Option<String> {
        self.service.as_ref()?;
        let (id, tags) = match kind(action)? {
            "create" => {
                let node = action.get("node")?;
                let id = node.get("id").and_then(Json::as_str)?;
                let projected = match node.get("collection_tags") {
                    Some(_) => None,
                    None => shared.and_then(|view| view.lookup_node(id)),
                };
                (id, world::create_tags(node, projected.as_ref()))
            }
            "set_tags" => {
                let tags = action.get("tags").and_then(Json::as_array)?;
                (action.get("id").and_then(Json::as_str)?, tags.iter().filter_map(Json::as_str).map(str::to_owned).collect())
            }
            _ => return None,
        };
        tags.iter().any(|tag| self.hears(lua, ctx, tag)).then(|| id.to_owned())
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
pub(crate) fn before_receive(
    lua: &Lua,
    ctx: &WorldRef,
    delta: &Json,
    shared: Option<&SharedProjectedWorldView>,
) -> mlua::Result<(Option<Json>, Ticket)> {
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
    // What each fresh event a script hears hands over, by action index; and
    // the Instance each create or tag write gives to a tag's added handlers.
    let mut heard = HashMap::<usize, HashSet<String>>::new();
    let mut tags = TagListeners::new(ctx);
    let mut tagged = false;
    for (index, action) in actions.iter().enumerate() {
        if !fresh(action) {
            continue;
        }
        if kind(action) == Some("event") {
            if let Some(refs) = heard_refs(lua, ctx, action) {
                heard.insert(index, refs);
            }
        } else if let Some(id) = tags.heard(lua, ctx, action, shared) {
            heard.insert(index, HashSet::from([id]));
            tagged = true;
        }
    }
    if tagged {
        ticket.applied_from = super::scheduler::enqueue_mark(lua);
    }
    let mut changed = None;
    if actions.iter().any(|a| is_removal(a) && fresh(a)) {
        // Earlier holds: the latest one pinning each Instance, and the one
        // each held removal waits in.
        let mut pinned_by = HashMap::<String, usize>::new();
        let mut held_by = HashMap::<String, usize>::new();
        if let Some(pins) = pins(lua) {
            for (index, hold) in pins.borrow().holds.iter().enumerate() {
                pinned_by.extend(hold.ids.iter().map(|id| (id.clone(), index)));
                held_by.extend(hold.removals.iter().map(|(_, _, id)| (id.clone(), index)));
            }
        }
        if !heard.is_empty() || !pinned_by.is_empty() {
            changed = hold_removals(ctx, actions, &fresh, &heard, &pinned_by, &held_by, &mut ticket);
        }
    }
    ticket.pinned = heard.into_values().flatten().collect();
    Ok((changed.map(|out| {
        let mut stripped = delta.clone();
        stripped["actions"] = Json::Array(out);
        stripped
    }), ticket))
}

/// The removals of `actions` that wait for handlers go to `ticket`; returns
/// the actions to apply now when any did.
fn hold_removals(
    ctx: &WorldRef,
    actions: &[Json],
    fresh: &dyn Fn(&Json) -> bool,
    heard: &HashMap<usize, HashSet<String>>,
    pinned_by: &HashMap<String, usize>,
    held_by: &HashMap<String, usize>,
    ticket: &mut Ticket,
) -> Option<Vec<Json>> {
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
    let world = ctx.borrow();
    let parent = |id: &str| -> Option<String> {
        match created_parent.get(id) {
            Some(parent) => Some((*parent).to_owned()),
            None => world.nodes.live_parent_str(id).map(Cow::into_owned),
        }
    };
    // A removal the batch makes as sent: of an Instance there is, and not
    // written again later in this batch (parented back).
    let applies = |index: usize, id: &str| {
        !last_touch.get(id).is_some_and(|&last| last > index)
            && (world.nodes.is_live(id) || created_parent.contains_key(id))
    };
    // First the removals of pinned Instances themselves (pinned when the
    // removal is read), with where each waits: a later removal inside one
    // waits with it, and so does an earlier one (Arsenal removes a rocket's
    // children after the rocket; children first is handled the same way).
    let mut own = HashMap::<&str, Slot>::new();
    let mut pinned_now = HashSet::<&str>::new();
    for (index, action) in actions.iter().enumerate() {
        if !fresh(action) {
            continue;
        }
        if let Some(refs) = heard.get(&index) {
            pinned_now.extend(refs.iter().map(String::as_str));
        } else if is_removal(action) {
            for id in removal_roots(action) {
                if !applies(index, id) {
                    continue;
                }
                let slot = if pinned_now.contains(id) {
                    Some(Slot::Batch)
                } else {
                    pinned_by.get(id).map(|&hold| Slot::Earlier(hold))
                };
                if let Some(slot) = slot {
                    own.insert(id, slot);
                }
            }
        }
    }
    let mut out = Vec::with_capacity(actions.len());
    let mut changed = false;
    pinned_now.clear();
    // For an Instance: the latest slot that it, or one of its ancestors, makes
    // a removal inside it wait for (pinned now, its own removal waiting).
    // Shared by the many removals of one torn-down model; reset when an event
    // pins more.
    let mut inside = HashMap::<String, Option<Slot>>::new();
    for (index, action) in actions.iter().enumerate() {
        if !fresh(action) {
            out.push(action.clone());
            continue;
        }
        if let Some(refs) = heard.get(&index) {
            pinned_now.extend(refs.iter().map(String::as_str));
            inside.clear();
        }
        if !is_removal(action) {
            out.push(action.clone());
            continue;
        }
        let sequence = action["sequence"].as_u64().unwrap_or(0);
        let action_kind = kind(action).unwrap_or("remove");
        let mut keep = Vec::new();
        let mut held_any = false;
        for id in removal_roots(action) {
            let mut slot = None;
            if applies(index, id) {
                // Up to the first ancestor already known, then back down.
                let mut chain = Vec::new();
                let mut above = None;
                let mut current = parent(id);
                for _ in 0..MAX_DEPTH {
                    let Some(ancestor) = current else { break };
                    if let Some(&known) = inside.get(&ancestor) {
                        above = known;
                        break;
                    }
                    current = parent(&ancestor);
                    chain.push(ancestor);
                }
                for ancestor in chain.into_iter().rev() {
                    if pinned_now.contains(ancestor.as_str()) || pinned_by.contains_key(&ancestor) {
                        let waits = own.get(ancestor.as_str()).copied()
                            .or_else(|| held_by.get(&ancestor).map(|&hold| Slot::Earlier(hold)));
                        above = above.max(waits);
                    }
                    inside.insert(ancestor, above);
                }
                slot = own.get(id).copied().max(above);
            }
            let removal = (sequence, action_kind.to_owned(), id.to_owned());
            match slot {
                Some(Slot::Batch) => ticket.removals.push(removal),
                Some(Slot::Earlier(hold)) => ticket.earlier.push((hold, removal)),
                None => {
                    keep.push(id);
                    continue;
                }
            }
            held_any = true;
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
    changed.then_some(out)
}

/// After this batch's events were fired (`mark` was the scheduler's enqueue
/// mark right before; None when the receipt stopped before firing them):
/// keep what they pin until the handlers they queued have started; with none
/// queued, apply this batch's held removals now. Runs for every batch that
/// went into the world, so nothing `before_receive` took out is lost.
pub(crate) fn after_events(lua: &Lua, ctx: &WorldRef, ticket: Ticket, mark: Option<u64>) -> mlua::Result<()> {
    let Ticket { pinned, removals, earlier, applied_from } = ticket;
    // Tag handlers were queued while the batch applied; server events after.
    let mark = applied_from.or(mark);
    let pins = pins(lua);
    let mut now = Vec::new();
    // No hold was added or released since `before_receive` read their indexes.
    match &pins {
        Some(pins) => {
            let mut pins = pins.borrow_mut();
            for (index, removal) in earlier {
                match pins.holds.get_mut(index) {
                    Some(hold) => hold.removals.push(removal),
                    None => now.push(removal),
                }
            }
        }
        None => now.extend(earlier.into_iter().map(|(_, removal)| removal)),
    }
    if !pinned.is_empty() || !removals.is_empty() {
        let end = super::scheduler::enqueue_mark(lua);
        let queued = match (&pins, mark, end) {
            (Some(_), Some(mark), Some(end)) if mark < end => {
                super::scheduler::queued_in_ranges(lua, &[(mark, end)])[0].then_some((mark, end))
            }
            _ => None,
        };
        match (&pins, queued) {
            (Some(pins), Some(queued)) => {
                let mut pins = pins.borrow_mut();
                let step = pins.steps;
                pins.holds.push(Hold { ids: pinned, queued, removals, since: Instant::now(), step });
                let extra = pins.holds.len().saturating_sub(MAX_HOLDS);
                now.extend(pins.holds.drain(..extra).flat_map(|hold| hold.removals));
            }
            _ => now.extend(removals),
        }
    }
    replay(lua, ctx, now)
}

/// Apply the held removals whose handlers have all started (call after each
/// scheduler step).
pub(crate) fn release_due(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    if let Some(pins) = pins(lua) {
        let mut pins = pins.borrow_mut();
        pins.steps = pins.steps.wrapping_add(1);
    }
    release(lua, ctx, None)
}

fn release(lua: &Lua, ctx: &WorldRef, incoming: Option<&[Json]>) -> mlua::Result<()> {
    let Some(pins) = pins(lua) else { return Ok(()) };
    if pins.borrow().holds.is_empty() {
        return Ok(());
    }
    // What the incoming batch writes; a re-sent stale prefix writes nothing.
    let previous = ctx.borrow().sequence;
    let touched_ids: HashSet<&str> = incoming.into_iter().flatten()
        .filter(|a| a.get("sequence").and_then(Json::as_u64).is_some_and(|s| s > previous))
        .filter(|a| kind(a) != Some("event") && !is_removal(a))
        .filter_map(touched)
        .collect();
    let (holds, steps) = {
        let mut pins = pins.borrow_mut();
        (std::mem::take(&mut pins.holds), pins.steps)
    };
    let ranges: Vec<(u64, u64)> = holds.iter().map(|hold| hold.queued).collect();
    let waiting = super::scheduler::queued_in_ranges(lua, &ranges);
    let mut due = Vec::new();
    let mut kept = Vec::with_capacity(holds.len());
    for (mut hold, waiting) in holds.into_iter().zip(waiting) {
        let expired = hold.since.elapsed() >= MAX_HOLD && steps.wrapping_sub(hold.step) >= MIN_HOLD_STEPS;
        if !waiting || expired {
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
    if !due.is_empty() && !kept.is_empty() {
        due = wait_for_later_holds(ctx, due, &mut kept, &touched_ids);
    }
    {
        let mut pins = pins.borrow_mut();
        kept.append(&mut pins.holds);
        pins.holds = kept;
    }
    replay(lua, ctx, due)
}

/// A due removal that would take away an Instance a still waiting hold pins
/// (the removed Instance itself, or one inside it) waits for the latest such
/// hold instead: an earlier event's handlers starting must not destroy what a
/// later event handed its own. Not when the incoming batch writes it.
fn wait_for_later_holds(ctx: &WorldRef, due: Vec<Removal>, kept: &mut [Hold], touched: &HashSet<&str>) -> Vec<Removal> {
    let due_ids: HashSet<&str> = due.iter()
        .map(|(_, _, id)| id.as_str())
        .filter(|id| !touched.contains(id))
        .collect();
    if due_ids.is_empty() {
        return due;
    }
    let mut wait = HashMap::<String, usize>::new();
    {
        let world = ctx.borrow();
        for (index, hold) in kept.iter().enumerate() {
            for pinned in &hold.ids {
                let mut current = Some(pinned.clone());
                for _ in 0..MAX_DEPTH {
                    let Some(id) = current else { break };
                    current = world.nodes.live_parent_str(&id).map(Cow::into_owned);
                    if due_ids.contains(id.as_str()) {
                        wait.insert(id, index);
                    }
                }
            }
        }
    }
    if wait.is_empty() {
        return due;
    }
    due.into_iter().filter_map(|removal| match wait.get(&removal.2) {
        Some(&index) => {
            kept[index].removals.push(removal);
            None
        }
        None => Some(removal),
    }).collect()
}

/// Apply held removals as the received removals they were, in their order.
/// The world has moved past their sequence numbers since, so it is read back
/// to just before the oldest for the apply and then restored.
fn replay(lua: &Lua, ctx: &WorldRef, removals: Vec<Removal>) -> mlua::Result<()> {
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
    // Released after a scheduler step (not inside a received batch): the
    // removals' handlers go ahead of unstarted work no receipt queued, as a
    // batch's do (`frame_phases::receipt_before_unstarted_work`).
    let receipt = super::scheduler::receipt_scope(lua);
    let mark = super::scheduler::enqueue_mark(lua);
    ctx.borrow_mut().sequence = first - 1;
    let result = world::apply_delta_with_lua(lua, ctx, &delta, None);
    {
        let mut world = ctx.borrow_mut();
        world.sequence = saved;
        if result.is_err() {
            // A rejected apply rolled the snapshot's sequence back to ours.
            world.note_snapshot_write();
            world.snapshot["sequence"] = json!(saved);
        }
    }
    result?;
    if receipt.outermost() {
        if let Some(scheduler) = lua.app_data_ref::<super::scheduler::SchedulerRef>().map(|s| s.clone()) {
            let immediate = super::immediate_signals::signal_behavior(ctx).immediate();
            super::frame_phases::receipt_before_unstarted_work(lua, &scheduler, mark, immediate);
        }
    }
    drop(receipt);
    super::remotes::cleanup_destroyed_instances(lua, ctx).map(|_| ())
}

#[cfg(test)]
pub(crate) fn held_count(lua: &Lua) -> usize {
    pins(lua).map_or(0, |pins| pins.borrow().holds.iter().map(|hold| hold.removals.len()).sum())
}

/// Ages the oldest hold past `MAX_HOLD` and `MIN_HOLD_STEPS`, as a stalled
/// scheduler would (steps end, its handlers never start).
#[cfg(test)]
pub(crate) fn expire_oldest(lua: &Lua) {
    if let Some(pins) = pins(lua) {
        let mut pins = pins.borrow_mut();
        let steps = pins.steps;
        if let Some(hold) = pins.holds.first_mut() {
            hold.since = Instant::now().checked_sub(MAX_HOLD + Duration::from_secs(1)).unwrap_or(hold.since);
            hold.step = steps.wrapping_sub(MIN_HOLD_STEPS);
        }
    }
}

/// Ages every hold past `MAX_HOLD` without a scheduler step ending, as one
/// long step would.
#[cfg(test)]
pub(crate) fn outlast_max_hold(lua: &Lua) {
    if let Some(pins) = pins(lua) {
        for hold in &mut pins.borrow_mut().holds {
            hold.since = Instant::now().checked_sub(MAX_HOLD + Duration::from_secs(1)).unwrap_or(hold.since);
        }
    }
}
