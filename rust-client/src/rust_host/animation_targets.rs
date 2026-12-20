//! Local animation targets. A clip can be shared by many animators: only the
//! individual track owns overrides, and only the current rig can resolve them.
use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Joint,
    Face,
}

// Reuse the rig cache's header and endpoint invalidation. Ordinary tracks
// don't build an inverse index or do a second lookup on each channel.
pub(super) struct Index(HashMap<Rc<str>, Kind>);

fn resolve<'a>(ctx: &WorldRef, rig: &'a Rig, id: &str, kind: Kind) -> Option<&'a Rc<str>> {
    let index = rig.explicit_targets.get_or_init(|| {
        let joints = rig
            .bindings
            .values()
            .flat_map(|m| m.values())
            .flatten()
            .map(|id| (id.clone(), Kind::Joint));
        let faces = rig
            .face_controls
            .values()
            .flatten()
            .map(|id| (id.clone(), Kind::Face));
        Box::new(Index(joints.chain(faces).collect()))
    });
    if let Some((target, actual)) = index.0.get_key_value(id) {
        return (*actual == kind).then_some(target);
    }
    if kind == Kind::Joint && world::is_a(ctx, id, "BasePart") {
        return ik::incoming(ctx, rig, id);
    }
    None
}

pub(super) struct Branches {
    skeleton: HashMap<Rc<str>, Vec<Rc<str>>>,
    body: HashMap<Rc<str>, Vec<Rc<str>>>,
}

pub(super) fn branches(
    ctx: &WorldRef,
    bindings: &HashMap<String, HashMap<String, Vec<Rc<str>>>>,
    faces: &HashMap<String, Vec<Rc<str>>>,
    endpoints: Vec<(Rc<str>, String, String)>,
    body_parents: &HashMap<String,String>,
) -> Option<Box<Branches>> {
    let repeated: HashSet<&str> = bindings.values().flat_map(|m| m.values())
        .filter(|ids| ids.len() > 1).flatten().map(|id| id.as_ref()).collect();
    let repeated_faces = faces.values().filter(|ids| ids.len() > 1).flatten();
    if repeated.is_empty() && faces.values().all(|ids| ids.len() <= 1) { return None; }
    // Follow actual joint endpoints, not Instance parents: motors may be
    // stored anywhere in the model. Stop at ambiguous incoming links.
    let incoming = |body: bool| {
        let mut incoming = HashMap::new();
        for (id, a, b) in &endpoints {
            let a = if body { body_parents.get(id.as_ref()).unwrap_or(a) } else { a };
            incoming.entry(b.as_str()).and_modify(|prev| {
                if *prev != Some(a.as_str()) { *prev = None; }
            }).or_insert(Some(a.as_str()));
        }
        incoming
    };
    let skeleton = incoming(false);
    let body = (!body_parents.is_empty()).then(|| incoming(true));
    let w = ctx.borrow();
    let mut names = HashMap::<String,Rc<str>>::new();
    let mut branches = Branches { skeleton: HashMap::new(), body: HashMap::new() };
    let joints = endpoints.iter().filter(|(id,_,_)| repeated.contains(id.as_ref()))
        .map(|(id,a,_)| (id, a.as_str()));
    let heads = repeated_faces.filter_map(|id| {
        let node = w.nodes.get(id)?;
        Some((id, node.parent.as_deref()?.to_owned()))
    }).collect::<Vec<_>>();
    // Include the immediate parent so a body alias cannot be mistaken for
    // a bone path. Only retain a second path where the two actually differ.
    let mut path = |a: &str, incoming: &HashMap<&str, Option<&str>>| {
        let mut parents = Vec::new();
        let mut current = a;
        let mut seen = HashSet::new();
        while parents.len() < 63 && seen.insert(current) {
            if let Some(name) = names.get(current) {
                parents.push(name.clone());
            } else {
                let Some(name) = w.nodes.header_name(current) else { break };
                let name: Rc<str> = name.as_ref().into();
                names.insert(current.to_owned(),name.clone());
                parents.push(name);
            }
            let Some(&Some(parent)) = incoming.get(current) else { break };
            current = parent;
        }
        parents
    };
    for (id, a) in joints.chain(heads.iter().map(|(id,head)| (*id,head.as_str()))) {
        let parents = path(a, &skeleton);
        if let Some(body) = &body {
            let owner = body_parents.get(id.as_ref()).map_or(a,String::as_str);
            let alternate = path(owner,body);
            if alternate != parents { branches.body.insert(id.clone(),alternate); }
        }
        branches.skeleton.insert(id.clone(), parents);
    }
    Some(Box::new(branches))
}

pub(super) fn joints<'a>(
    ctx: &WorldRef,
    rig: &'a Rig,
    t: Option<&TrackState>,
    path: &'a [String],
) -> Option<impl Iterator<Item=&'a Rc<str>>> {
    let [.., parent, name] = path else {
        return None;
    };
    let candidates = if let Some(id) = t.and_then(|t| t.targets.as_ref()).and_then(|m| m.get(name)) {
        std::slice::from_ref(resolve(ctx, rig, id, Kind::Joint)?)
    } else {
        rig.bindings.get(parent)?.get(name)?.as_slice()
    };
    Some(matching(rig, candidates, &path[..path.len()-1]))
}

// Ancestors run outward from the joint, while clip paths run inward.
// An incomplete chain can match, but a known conflicting name cannot.
pub(super) fn branch_depth<A: AsRef<str>, S: AsRef<str>>(ancestors: &[A], prefix: &[S]) -> Option<usize> {
    for (actual, requested) in ancestors.iter().zip(prefix.iter().rev()) {
        if actual.as_ref() != requested.as_ref() { return None; }
    }
    Some(ancestors.len().min(prefix.len()))
}

pub(super) fn matching<'a, S: AsRef<str>>(
    rig: &'a Rig, candidates: &'a [Rc<str>], prefix: &'a [S],
) -> impl Iterator<Item=&'a Rc<str>> {
    let score = move |id: &Rc<str>| {
        let branches = rig.branches.as_ref()?;
        let primary = branch_depth(branches.skeleton.get(id)?, prefix);
        primary.max(branches.body.get(id).and_then(|p| branch_depth(p,prefix)))
    };
    // Explicit overrides are already resolved to a single target.
    let disambiguate = candidates.len() > 1 && prefix.len() > 1;
    let best = disambiguate.then(|| candidates.iter().filter_map(score).max()).flatten();
    candidates.iter().filter(move |id| !disambiguate || best.is_some() && score(id) == best)
}

pub(super) fn faces<'a>(
    ctx: &WorldRef,
    rig: &'a Rig,
    t: Option<&TrackState>,
    path: &[Rc<str>],
) -> Option<&'a [Rc<str>]> {
    let [.., parent, name, _] = path else {
        return None;
    };
    if let Some(id) = t.and_then(|t| t.targets.as_ref()).and_then(|m| m.get(name.as_ref())) {
        return resolve(ctx, rig, id, Kind::Face).map(std::slice::from_ref);
    }
    Some(rig.face_controls.get(parent.as_ref())?.as_slice())
}

fn names(poses: &animation_clip::PoseData) -> impl Iterator<Item = (&str, Kind)> {
    poses
        .channels
        .iter()
        .filter_map(|c| match &*c.path {
            [.., _, name] => Some((name.as_str(), Kind::Joint)),
            _ => None,
        })
        .chain(poses.numbers.iter().filter_map(|c| match &*c.path {
            [.., _, name, _] => Some((name.as_ref(), Kind::Face)),
            _ => None,
        }))
}
fn target_kind(store: &Store, t: &TrackState, name: &str) -> mlua::Result<Option<Kind>> {
    let mut found = None;
    let mut loaded = false;
    for clip in t.clip_ids().filter_map(|id| store.animation_clips.get(id)) {
        loaded = true;
        let poses = clip.poses();
        for (key, kind) in names(&poses) {
            if key != name { continue; }
            if found.is_some_and(|previous| previous != kind) {
                return Err(err("Ambiguous animation target"));
            }
            found = Some(kind);
        }
    }
    if !loaded { return Err(err("Animation is not loaded")); }
    Ok(found)
}

fn track_rig(lua: &Lua, t: &TrackState) -> mlua::Result<Option<Rc<Rig>>> {
    let Some(store) = lua.app_data_ref::<Store>() else {
        return Ok(None);
    };
    let now = t.world.borrow().nodes.sync_cursor();
    let mut cache = store.animation_poses.rigs.borrow_mut();
    cached_rig(&t.world, &mut cache, &t.animator, false, now)
}

// A single Instance cannot describe two different bindings. The default
// player can still animate all matches; don't return an arbitrary one.
fn current(lua: &Lua, t: &TrackState, name: &str) -> mlua::Result<Option<Rc<str>>> {
    let Some(store) = lua.app_data_ref::<Store>() else { return Ok(None) };
    let Ok(Some(kind)) = target_kind(&store, t, name) else { return Ok(None) };
    let Some(rig) = track_rig(lua, t)? else {
        return Ok(None);
    };
    if let Some(id) = t.targets.as_ref().and_then(|m| m.get(name)) {
        return Ok(resolve(&t.world, &rig, id, kind).map(|_| id.clone()));
    }
    let mut result: Option<Rc<str>> = None;
    for clip in t.clip_ids().filter_map(|id| store.animation_clips.get(id)) {
        let poses = clip.poses();
        let matches = poses
            .channels
            .iter()
            .filter(|c| c.path.last().is_some_and(|n| n == name))
            .filter_map(|c| joints(&t.world, &rig, Some(t), &c.path)).flatten()
            .chain(
                poses
                    .numbers
                    .iter()
                    .filter(|c| matches!(&*c.path,[..,_,n,_] if n.as_ref()==name))
                    .flat_map(|c| {
                        let ids = faces(&t.world, &rig, Some(t), &c.path).unwrap_or_default();
                        matching(&rig, ids, &c.path[..c.path.len()-2])
                    }),
            );
        for id in matches {
            if result.as_ref().is_some_and(|first| first != id) { return Ok(None); }
            result.get_or_insert_with(|| id.clone());
        }
    }
    Ok(result)
}

pub(in crate::rust_host::playback) fn add_methods<M: UserDataMethods<TrackHandle>>(m: &mut M) {
    m.add_method("GetTargetNames", |lua, track, ()| {
        let t = track.state.borrow();
        let Some(store) = lua.app_data_ref::<Store>() else { return lua.create_table() };
        let mut unique = BTreeSet::new();
        for clip in t.clip_ids().filter_map(|id| store.animation_clips.get(id)) {
            let poses = clip.poses();
            for (name, _) in names(&poses) {
                if !unique.contains(name) { unique.insert(name.to_owned()); }
            }
        }
        lua.create_sequence_from(unique)
    });
    m.add_method("GetTargetInstance", |lua, track, name: String| {
        let t = track.state.borrow();
        let Some(id) = current(lua, &t, &name)? else {
            return Ok(Value::Nil);
        };
        let ctx = t.world.clone();
        drop(t);
        world::instance(lua, &ctx, &id)
    });
    m.add_method(
        "SetTargetInstance",
        |lua, track, (name, target): (String, Value)| {
            let mut t = track.state.borrow_mut();
            if target.is_nil() {
                if let Some(overrides) = t.targets.as_mut() {
                    Rc::make_mut(overrides).remove(&name);
                    if overrides.is_empty() {
                        t.targets = None
                    }
                }
                return Ok(());
            }
            let id = world::instance_id(&target)
                .filter(|_| world::instance_belongs_to(&target, &t.world))
                .ok_or_else(|| err("Expected an Instance in this world"))?;
            let store = lua.app_data_ref::<Store>().ok_or_else(|| err("Animation is not loaded"))?;
            let kind = target_kind(&store, &t, &name)?.ok_or_else(|| err("Unknown animation target"))?;
            drop(store);
            let rig = track_rig(lua, &t)?.ok_or_else(|| err("Animator has no active rig"))?;
            if resolve(&t.world, &rig, &id, kind).is_none() {
                return Err(err(
                    "Target is not a compatible joint or face in the Animator's rig",
                ));
            }
            Rc::make_mut(t.targets.get_or_insert_with(Default::default)).insert(name, id.into());
            Ok(())
        },
    );
}
