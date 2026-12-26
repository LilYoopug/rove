//! Native `live_world_<verb>` requests (see live.rs): the world view behind the
//! app's minimap (live_ops/world.rs, features wave A). Everything here reads
//! the client's own world; nothing is sent to Roblox.
//!
//! Conventions (the frontend contract): studs; the map's X is right and Z is
//! down, so -Z (Roblox's forward) is up; `yaw` is degrees clockwise from -Z
//! (0 facing up, 90 facing +X), from the LookVector projected on XZ; positions
//! are rounded to 0.1 stud and angles to a degree, map parts to 0.5 stud.
use super::live_input::{part_frame, root_part, yaw_of};
use super::world::{self, WorldRef};
use mlua::{Lua, ObjectLike as _, Value};
use serde_json::{json, Value as Json};
use std::collections::HashMap;
use std::time::{Duration, Instant};

const MAP_BUDGET: Duration = Duration::from_millis(50);
const MAX_PROMPTS: usize = 50;
const MAX_SPAWNS: usize = 64;

pub fn request(lua: &Lua, world: &WorldRef, verb: &str, command: &Json) -> Result<Json, String> {
    let data = match verb {
        "snapshot" => snapshot(lua, world, command),
        "map" => map(lua, world, command),
        "roster" => Ok(json!({"players": roster(world)})),
        _ => Err(format!("unsupported live request: world_{verb}")),
    }?;
    Ok(json!({"ok": true, "values": [], "data": data}))
}

fn r1(n: f64) -> f64 {
    (n * 10.).round() / 10.
}

fn q(n: f64) -> f64 {
    (n * 2.).round() / 2.
}

fn deg(n: f64) -> f64 {
    n.round().rem_euclid(360.)
}

fn v3(p: [f64; 3]) -> Json {
    json!([r1(p[0]), r1(p[1]), r1(p[2])])
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn prop(ctx: &WorldRef, id: &str, key: &str) -> Option<Json> {
    world::get_property(ctx, id, key).ok()
}

fn text(ctx: &WorldRef, id: &str, key: &str) -> Option<String> {
    prop(ctx, id, key)?.as_str().map(str::to_owned)
}

fn number(ctx: &WorldRef, id: &str, key: &str) -> Option<f64> {
    prop(ctx, id, key)?.as_f64().filter(|n| n.is_finite())
}

fn reference(ctx: &WorldRef, id: &str, key: &str) -> Option<String> {
    prop(ctx, id, key)?["$ref"].as_str().map(str::to_owned).filter(|r| ctx.borrow().nodes.is_live(r))
}

/// A value set on the node itself (an overlay: a replicated pose, physics
/// feedback, a script's write), read without materializing the node; else
/// the full property read. Characters of other players carry such overlays
/// (their replicated poses), and a full read copies the whole overlay.
fn fast_prop(ctx: &WorldRef, id: &str, key: &str) -> Option<Json> {
    {
        let w = ctx.borrow();
        if let Some(data) = world::local_data(&w, id) {
            if let Some(value) = data.local_overrides.get(key).or_else(|| data.properties.local(key)) {
                return Some(value.clone());
            }
        }
    }
    prop(ctx, id, key)
}

fn parse_frame(value: &Json) -> Option<([f64; 3], [f64; 9])> {
    let raw = value.get("$cframe")?.as_object()?;
    let p = raw.get("position")?.as_array()?;
    let position = [p.first()?.as_f64()?, p.get(1)?.as_f64()?, p.get(2)?.as_f64()?];
    let rotation: [f64; 9] = match raw.get("rotation") {
        Some(Json::Array(r)) if r.len() == 9 => {
            let mut out = [0.; 9];
            for (slot, v) in out.iter_mut().zip(r) {
                *slot = v.as_f64()?;
            }
            out
        }
        None if !raw.contains_key("rotation_id") && !raw.contains_key("packed_rotation") => [1., 0., 0., 0., 1., 0., 0., 0., 1.],
        _ => super::cframe::wire_rotation(raw)?,
    };
    position.iter().chain(rotation.iter()).all(|n| n.is_finite()).then_some((position, rotation))
}

/// A part's frame: its own CFrame value when it has one, else the engine's
/// full reader (which also merges separate Position/Orientation writes).
fn fast_frame(ctx: &WorldRef, part: &str) -> Option<([f64; 3], [f64; 9])> {
    let own = {
        let w = ctx.borrow();
        world::local_data(&w, part).and_then(|data| {
            let alias = ["Position", "Orientation", "Rotation"].iter().any(|k| data.local_overrides.get(k).is_some());
            if alias {
                return None;
            }
            data.local_overrides.get("CFrame").or_else(|| data.properties.local("CFrame")).and_then(parse_frame)
        })
    };
    if own.is_some() {
        return own;
    }
    // A received part with nothing of its own: its received CFrame, unless
    // newer Position/Orientation values arrived separately (then the full reader).
    let received = {
        let w = ctx.borrow();
        let plain = world::local_data(&w, part).is_none()
            && super::geometry::pose_components(&w, part, true) == (false, false);
        plain.then(|| world::get_property_from_world(&w, part, "CFrame").ok()).flatten()
    };
    received.as_ref().and_then(parse_frame).or_else(|| part_frame(ctx, part))
}


fn game_ids(ctx: &WorldRef) -> (Json, Json) {
    let game = ctx.borrow().nodes.class_ids("DataModel").into_iter().next();
    let Some(game) = game else { return (Json::Null, Json::Null) };
    (prop(ctx, &game, "PlaceId").unwrap_or(Json::Null), prop(ctx, &game, "JobId").unwrap_or(Json::Null))
}

fn players(ctx: &WorldRef) -> Vec<String> {
    let service = ctx.borrow().services.get("Players").cloned();
    let Some(service) = service else { return Vec::new() };
    world::children(ctx, &service).into_iter().filter(|id| world::is_a(ctx, id, "Player")).collect()
}

fn local_player(ctx: &WorldRef) -> Option<String> {
    ctx.borrow().snapshot.get("local_player").and_then(Json::as_str).map(str::to_owned)
}

fn humanoid_of(ctx: &WorldRef, character: &str) -> Option<String> {
    let named = ctx.borrow().first_child_named(character, "Humanoid").filter(|h| world::is_a(ctx, h, "Humanoid"));
    named.or_else(|| world::children(ctx, character).into_iter().find(|c| world::is_a(ctx, c, "Humanoid")))
}

fn root_of(ctx: &WorldRef, character: &str) -> Option<String> {
    let named = ctx.borrow().first_child_named(character, "HumanoidRootPart").filter(|r| world::is_a(ctx, r, "BasePart"));
    named.or_else(|| root_part(ctx, character))
}

/// BrickColor JSON as a Color3 (0..1 each), through the engine's own palette.
fn brick_rgb(lua: &Lua, value: &Json) -> Option<[f64; 3]> {
    if let Some(c) = value.get("$color3").and_then(Json::as_array) {
        return Some([c.first()?.as_f64()?, c.get(1)?.as_f64()?, c.get(2)?.as_f64()?]);
    }
    let Value::UserData(brick) = super::values::from_json(lua, value).ok()? else { return None };
    let color: Value = brick.get("Color").ok()?;
    let encoded = super::values::to_json(lua, &color).ok()?;
    let c = encoded.get("$color3")?.as_array()?;
    Some([c.first()?.as_f64()?, c.get(1)?.as_f64()?, c.get(2)?.as_f64()?])
}

/// A player's name, display name and user id, which don't change while it
/// is in the server: read once per Player instance, not every frame.
#[derive(Default)]
struct Names(std::cell::RefCell<HashMap<String, (String, String, Json)>>);

fn names_of(lua: &Lua, ctx: &WorldRef, player: &str) -> (String, String, Json) {
    if lua.app_data_ref::<Names>().is_none() {
        lua.set_app_data(Names::default());
    }
    if let Some(cache) = lua.app_data_ref::<Names>() {
        if let Some(hit) = cache.0.borrow().get(player) {
            return hit.clone();
        }
    }
    let name = text(ctx, player, "Name")
        .or_else(|| ctx.borrow().nodes.header_name(player).map(|n| n.into_owned()))
        .unwrap_or_default();
    let display = text(ctx, player, "DisplayName").unwrap_or_else(|| name.clone());
    let user_id = prop(ctx, player, "UserId").unwrap_or(Json::Null);
    let row = (name, display, user_id);
    // A real user id never changes; an unset one (a test world) is read again.
    if !row.2.is_null() {
        if let Some(cache) = lua.app_data_ref::<Names>() {
            let mut cache = cache.0.borrow_mut();
            if cache.len() > 512 {
                cache.retain(|id, _| ctx.borrow().nodes.is_live(id));
            }
            cache.insert(player.to_owned(), row.clone());
        }
    }
    row
}

/// Each player's character, its root part and Humanoid, its health and team,
/// as last read (Player.Character can be slow to read: without a replicated
/// value it is looked up by name). Trusted while the character and root are
/// live, for at most a second; positions are read fresh every frame.
#[derive(Clone)]
struct Seen {
    character: Option<String>,
    root: Option<String>,
    humanoid: Option<String>,
    health: Option<f64>,
    team: (Json, Json),
    at: std::time::Instant,
}

#[derive(Default)]
struct SeenCache(std::cell::RefCell<HashMap<String, Seen>>);

/// Cache entries refreshed per frame at most (the rest wait for a later
/// frame), so a server's worth of players doesn't expire in one frame.
const REFRESHES_PER_FRAME: usize = 6;

fn seen_of(lua: &Lua, ctx: &WorldRef, teams: &mut Teams, player: &str, refreshed: &mut usize) -> Seen {
    if lua.app_data_ref::<SeenCache>().is_none() {
        lua.set_app_data(SeenCache::default());
    }
    let now = std::time::Instant::now();
    if let Some(cache) = lua.app_data_ref::<SeenCache>() {
        if let Some(seen) = cache.0.borrow().get(player) {
            let live = |id: &Option<String>| id.as_deref().is_none_or(|i| ctx.borrow().nodes.is_live(i));
            let fresh = now.duration_since(seen.at) < std::time::Duration::from_secs(1) || *refreshed >= REFRESHES_PER_FRAME;
            if fresh && live(&seen.character) && live(&seen.root) {
                return seen.clone();
            }
        }
    }
    *refreshed += 1;
    let character = reference(ctx, player, "Character");
    let root = character.as_deref().and_then(|c| root_of(ctx, c));
    let humanoid = character.as_deref().and_then(|c| humanoid_of(ctx, c));
    let health = humanoid.as_deref().and_then(|h| fast_prop(ctx, h, "Health")).and_then(|v| v.as_f64()).filter(|h| h.is_finite());
    let team = teams.of(lua, ctx, player);
    let seen = Seen { character, root, humanoid, health, team, at: now };
    if let Some(cache) = lua.app_data_ref::<SeenCache>() {
        let mut cache = cache.0.borrow_mut();
        if cache.len() > 512 {
            cache.retain(|id, _| ctx.borrow().nodes.is_live(id));
        }
        cache.insert(player.to_owned(), seen.clone());
    }
    seen
}

struct Teams(HashMap<String, (Json, Json)>);

impl Teams {
    /// A player's team name and color ([r, g, b], 0..1), null when neutral.
    fn of(&mut self, lua: &Lua, ctx: &WorldRef, player: &str) -> (Json, Json) {
        if prop(ctx, player, "Neutral").and_then(|v| v.as_bool()) == Some(true) {
            return (Json::Null, Json::Null);
        }
        let Some(team) = reference(ctx, player, "Team") else { return (Json::Null, Json::Null) };
        self.0
            .entry(team.clone())
            .or_insert_with(|| {
                let name = text(ctx, &team, "Name").map_or(Json::Null, Json::String);
                let color = prop(ctx, &team, "TeamColor")
                    .and_then(|c| brick_rgb(lua, &c))
                    .map_or(Json::Null, |c| json!([(c[0] * 1000.).round() / 1000., (c[1] * 1000.).round() / 1000., (c[2] * 1000.).round() / 1000.]));
                (name, color)
            })
            .clone()
    }
}

fn snapshot(lua: &Lua, ctx: &WorldRef, command: &Json) -> Result<Json, String> {
    let local = local_player(ctx);
    let (place_id, job_id) = game_ids(ctx);
    let workspace = ctx.borrow().services.get("Workspace").cloned();
    let streaming = workspace.as_deref().and_then(|w| prop(ctx, w, "StreamingEnabled")).and_then(|v| v.as_bool()) == Some(true);
    let radius = if streaming {
        workspace.as_deref().and_then(|w| number(ctx, w, "StreamingTargetRadius")).map_or(Json::Null, |r| json!(r))
    } else {
        Json::Null
    };
    // Your own character is read fresh (it is what you drive).
    let my_character = local.as_deref().and_then(|p| reference(ctx, p, "Character"));
    let my_root = my_character.as_deref().and_then(|c| root_of(ctx, c));
    let my_frame = my_root.as_deref().and_then(|r| fast_frame(ctx, r));
    let mut teams = Teams(HashMap::new());
    let mut rows = Vec::new();
    let mut me = Json::Null;
    let mut refreshed = 0usize;
    for player in players(ctx) {
        let (name, display, user_id) = names_of(lua, ctx, &player);
        let local_row = local.as_deref() == Some(player.as_str());
        let seen = seen_of(lua, ctx, &mut teams, &player, &mut refreshed);
        let (team, team_color) = seen.team.clone();
        let root = if local_row { my_root.clone() } else { seen.root.clone() };
        let frame = if local_row { my_frame } else { root.as_deref().and_then(|r| fast_frame(ctx, r)) };
        let humanoid = seen.humanoid.clone();
        let health = if local_row {
            humanoid.as_deref().and_then(|h| fast_prop(ctx, h, "Health")).and_then(|v| v.as_f64()).filter(|h| h.is_finite())
        } else {
            seen.health
        };
        let dist = match (frame, my_frame) {
            (Some(a), Some(b)) => {
                let d = ((a.0[0] - b.0[0]).powi(2) + (a.0[1] - b.0[1]).powi(2) + (a.0[2] - b.0[2]).powi(2)).sqrt();
                json!(r1(d))
            }
            _ => Json::Null,
        };
        let row = json!({
            "user_id": user_id,
            "name": name,
            "display_name": display,
            "team": team,
            "team_color": team_color,
            "pos": frame.map_or(Json::Null, |f| v3(f.0)),
            "yaw": frame.and_then(|f| yaw_of(&f.1)).map_or(Json::Null, |y| json!(deg(y))),
            "health": health.map_or(Json::Null, |h| json!(r1(h))),
            "dist": dist,
        });
        if local_row {
            me = me_row(lua, ctx, &row, my_root.as_deref(), humanoid.as_deref());
        }
        rows.push(row);
    }
    let mut frame = json!({
        "v": 1,
        "t": now_ms(),
        "place_id": place_id,
        "job_id": job_id,
        "me": me,
        "players": rows,
        "streaming": streaming,
        "radius": radius,
    });
    if command["prompts"] == true {
        let around = command["radius"].as_f64().unwrap_or(30.).clamp(1., 200.);
        frame["prompts"] = Json::Array(my_frame.map_or_else(Vec::new, |f| prompts(ctx, f.0, around)));
    }
    Ok(frame)
}

fn me_row(lua: &Lua, ctx: &WorldRef, row: &Json, root: Option<&str>, humanoid: Option<&str>) -> Json {
    let mut me = row.clone();
    if let Some(object) = me.as_object_mut() {
        object.remove("dist");
    }
    let velocity = root
        .and_then(|r| prop(ctx, r, "AssemblyLinearVelocity"))
        .and_then(|v| v.get("$vector3").cloned())
        .and_then(|v| Some([v[0].as_f64()?, v[1].as_f64()?, v[2].as_f64()?]));
    me["vel"] = velocity.map_or(json!([0, 0, 0]), v3);
    me["max_health"] = humanoid.and_then(|h| number(ctx, h, "MaxHealth")).map_or(Json::Null, |h| json!(r1(h)));
    me["sitting"] = json!(humanoid.and_then(|h| prop(ctx, h, "Sit")).and_then(|v| v.as_bool()).unwrap_or(false));
    me["state"] = humanoid
        .and_then(|h| {
            let callback = ctx.borrow().methods.get(&("Humanoid", "GetState")).cloned()?;
            let value = callback(lua, ctx, h, mlua::MultiValue::new()).ok()?.into_iter().next()?;
            let encoded = super::values::to_json(lua, &value).ok()?;
            encoded["$enum"]["name"].as_str().map(|n| json!(n))
        })
        .unwrap_or(Json::Null);
    me["camera_yaw"] = super::live_input::camera_yaw(ctx).map_or(Json::Null, |y| json!(deg(y)));
    me["walking"] = match (super::live_input::walking(lua), me["pos"].as_array()) {
        (Some(target), Some(pos)) => {
            let p = [pos[0].as_f64().unwrap_or(0.), pos[1].as_f64().unwrap_or(0.), pos[2].as_f64().unwrap_or(0.)];
            let d = ((target[0] - p[0]).powi(2) + (target[2] - p[2]).powi(2)).sqrt();
            json!({"target": v3(target), "distance": r1(d)})
        }
        (Some(target), None) => json!({"target": v3(target), "distance": Json::Null}),
        _ => Json::Null,
    };
    me
}

fn full_name(ctx: &WorldRef, id: &str) -> String {
    let mut names = Vec::new();
    let mut current = Some(id.to_owned());
    for _ in 0..32 {
        let Some(node) = current else { break };
        let class = ctx.borrow().nodes.class_name(&node).unwrap_or_default().to_owned();
        if class == "DataModel" {
            break;
        }
        names.push(ctx.borrow().nodes.header_name(&node).map(|n| n.into_owned()).unwrap_or_default());
        current = ctx.borrow().nodes.parent(&node).flatten();
    }
    names.reverse();
    names.join(".")
}

/// Where a prompt is: its part, its Attachment's world position, or its
/// model's PrimaryPart.
fn prompt_position(ctx: &WorldRef, prompt: &str) -> Option<[f64; 3]> {
    let parent = ctx.borrow().nodes.parent(prompt).flatten()?;
    if world::is_a(ctx, &parent, "BasePart") {
        return part_frame(ctx, &parent).map(|f| f.0);
    }
    if world::is_a(ctx, &parent, "Attachment") {
        let p = prop(ctx, &parent, "WorldPosition")?;
        let v = p.get("$vector3")?.as_array()?;
        return Some([v.first()?.as_f64()?, v.get(1)?.as_f64()?, v.get(2)?.as_f64()?]);
    }
    if world::is_a(ctx, &parent, "Model") {
        let primary = reference(ctx, &parent, "PrimaryPart")?;
        return part_frame(ctx, &primary).map(|f| f.0);
    }
    None
}

fn prompts(ctx: &WorldRef, me: [f64; 3], radius: f64) -> Vec<Json> {
    let ids: Vec<String> = ctx.borrow().nodes.live_class_ids("ProximityPrompt").into_iter().map(str::to_owned).collect();
    let mut found = Vec::new();
    for id in ids {
        if prop(ctx, &id, "Enabled").and_then(|v| v.as_bool()) == Some(false) {
            continue;
        }
        let Some(pos) = prompt_position(ctx, &id) else { continue };
        let d = ((pos[0] - me[0]).powi(2) + (pos[1] - me[1]).powi(2) + (pos[2] - me[2]).powi(2)).sqrt();
        if d > radius {
            continue;
        }
        let key = prop(ctx, &id, "KeyboardKeyCode").and_then(|v| v["$enum"]["name"].as_str().map(str::to_owned));
        found.push((d, json!({
            "path": full_name(ctx, &id),
            "action": text(ctx, &id, "ActionText").unwrap_or_default(),
            "object": text(ctx, &id, "ObjectText").unwrap_or_default(),
            "pos": v3(pos),
            "key": key.unwrap_or_else(|| "E".into()),
            "hold": number(ctx, &id, "HoldDuration").unwrap_or(0.),
            "dist": r1(d),
        })));
    }
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found.into_iter().take(MAX_PROMPTS).map(|(_, row)| row).collect()
}

/// Every player's name and id, for the roster events.
pub(super) fn roster(ctx: &WorldRef) -> Vec<Json> {
    players(ctx)
        .into_iter()
        .map(|player| {
            let name = text(ctx, &player, "Name").unwrap_or_default();
            json!({
                "user_id": prop(ctx, &player, "UserId").unwrap_or(Json::Null),
                "name": name.clone(),
                "display_name": text(ctx, &player, "DisplayName").unwrap_or(name),
            })
        })
        .collect()
}

/// Whether a part belongs to the map: under Workspace and in no character.
fn on_map(ctx: &WorldRef, part: &str, workspace: &str, characters: &[String], memo: &mut HashMap<String, bool>) -> bool {
    let mut chain = Vec::new();
    let mut current = ctx.borrow().nodes.parent(part).flatten();
    let mut answer = false;
    for _ in 0..64 {
        let Some(node) = current else { break };
        if let Some(known) = memo.get(&node) {
            answer = *known;
            break;
        }
        if node == workspace {
            answer = true;
            break;
        }
        if characters.contains(&node) {
            answer = false;
            break;
        }
        current = ctx.borrow().nodes.parent(&node).flatten();
        chain.push(node);
    }
    for node in chain {
        memo.insert(node, answer);
    }
    answer
}

fn map(lua: &Lua, ctx: &WorldRef, command: &Json) -> Result<Json, String> {
    let started = Instant::now();
    let radius = command["radius"].as_f64().unwrap_or(400.).clamp(50., 2000.);
    let max_parts = command["max_parts"].as_u64().unwrap_or(3000).clamp(500, 8000) as usize;
    let (place_id, job_id) = game_ids(ctx);
    let Some(workspace) = ctx.borrow().services.get("Workspace").cloned() else {
        return Err("This client has no Workspace yet".into());
    };
    let characters: Vec<String> = players(ctx).iter().filter_map(|p| reference(ctx, p, "Character")).collect();
    let centre = local_player(ctx)
        .and_then(|p| reference(ctx, &p, "Character"))
        .and_then(|c| root_of(ctx, &c))
        .and_then(|r| part_frame(ctx, &r))
        .map(|f| [f.0[0], f.0[2]])
        .unwrap_or([0., 0.]);
    // The broad phase's own boxes (no property reads), nearest first, so the
    // budget or the part cap keeps what is around you.
    let mut candidates: Vec<(f64, String, [f64; 3], [f64; 3], [f64; 9])> = Vec::new();
    {
        let w = ctx.borrow();
        let low = [centre[0] - radius, -1e6, centre[1] - radius];
        let high = [centre[0] + radius, 1e6, centre[1] + radius];
        let mut unposed = Vec::new();
        super::geometry::RayCache::part_boxes(&w, low, high, |id, pose| {
            match pose {
                Some((pos, size, rot)) => {
                    let d = (pos[0] - centre[0]).hypot(pos[2] - centre[1]);
                    if d.is_finite() && size.iter().all(|n| n.is_finite()) {
                        candidates.push((d, id.to_owned(), pos, size, rot));
                    }
                }
                None if unposed.len() < 4096 => unposed.push(id.to_owned()),
                None => {}
            }
            candidates.len() < 200_000 && started.elapsed() < MAP_BUDGET / 2
        });
        drop(w);
        for id in unposed {
            let size = prop(ctx, &id, "Size").and_then(|v| {
                let v = v.get("$vector3")?.as_array()?.clone();
                Some([v.first()?.as_f64()?, v.get(1)?.as_f64()?, v.get(2)?.as_f64()?])
            });
            if let (Some(size), Some((pos, rot))) = (size, part_frame(ctx, &id)) {
                let d = (pos[0] - centre[0]).hypot(pos[2] - centre[1]);
                if d.is_finite() && size.iter().all(|n| n.is_finite()) {
                    candidates.push((d, id, pos, size, rot));
                }
            }
            if started.elapsed() >= MAP_BUDGET / 2 {
                break;
            }
        }
    }
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut memo = HashMap::new();
    let mut parts = Vec::new();
    let mut spawns = Vec::new();
    let mut count = 0usize;
    let mut truncated = false;
    for (index, (_, id, pos, size, rot)) in candidates.iter().enumerate() {
        let (pos, size, rot) = (*pos, *size, *rot);
        if index % 64 == 0 && started.elapsed() > MAP_BUDGET {
            truncated = true;
            break;
        }
        if !on_map(ctx, id, &workspace, &characters, &mut memo) {
            continue;
        }
        if !rot.iter().all(|n| n.is_finite()) {
            continue;
        }
        let spawn = world::is_a(ctx, id, "SpawnLocation");
        if spawn && spawns.len() < MAX_SPAWNS {
            spawns.push(v3(pos));
        }
        // Half axes in world space: the rotation's columns times half the size.
        let axes: [[f64; 3]; 3] = std::array::from_fn(|i| {
            [rot[i] * size[i] / 2., rot[3 + i] * size[i] / 2., rot[6 + i] * size[i] / 2.]
        });
        let horizontal = |a: &[f64; 3]| a[0].hypot(a[2]);
        let yaw = if horizontal(&axes[0]) > 1e-3 {
            axes[0][2].atan2(axes[0][0])
        } else {
            axes[2][2].atan2(axes[2][0]) - std::f64::consts::FRAC_PI_2
        };
        let (u, v) = ([yaw.cos(), yaw.sin()], [-yaw.sin(), yaw.cos()]);
        let extent = |d: [f64; 2]| 2. * axes.iter().map(|a| (a[0] * d[0] + a[2] * d[1]).abs()).sum::<f64>();
        let (sx, sz) = (extent(u), extent(v));
        if sx * sz < 4. {
            continue;
        }
        let transparency = fast_prop(ctx, id, "Transparency").and_then(|v| v.as_f64()).unwrap_or(0.);
        let collide = fast_prop(ctx, id, "CanCollide").and_then(|v| v.as_bool()).unwrap_or(true);
        if transparency >= 0.95 && !collide {
            continue;
        }
        let radius_reach = (pos[0] - centre[0]).hypot(pos[2] - centre[1]) - 0.5 * sx.hypot(sz);
        if radius_reach > radius {
            continue;
        }
        count += 1;
        if parts.len() >= max_parts {
            truncated = true;
            continue;
        }
        let top = pos[1] + axes.iter().map(|a| a[1].abs()).sum::<f64>();
        let color = fast_prop(ctx, id, "Color")
            .and_then(|c| brick_rgb(lua, &c))
            .map_or(0xa3a2a5, |c| {
                let byte = |x: f64| ((x.clamp(0., 1.) * 255.).round() as u32) & 0xff;
                (byte(c[0]) << 16) | (byte(c[1]) << 8) | byte(c[2])
            });
        let material = fast_prop(ctx, id, "Material");
        let name = ctx.borrow().nodes.header_name(id).map(|n| n.to_lowercase()).unwrap_or_default();
        let liquid = material.as_ref().is_some_and(|m| m["$enum"]["name"] == "Water" || m.as_i64() == Some(2048))
            || name.contains("water")
            || name.contains("lava");
        let flags = u8::from(transparency >= 0.5) | (u8::from(!collide) << 1) | (u8::from(spawn) << 2) | (u8::from(liquid) << 3);
        parts.push((top, json!([q(pos[0]), q(pos[2]), q(sx), q(sz), deg(yaw.to_degrees()), q(top), color, flags])));
    }
    parts.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok(json!({
        "v": 1,
        "t": now_ms(),
        "place_id": place_id,
        "job_id": job_id,
        "center": [r1(centre[0]), r1(centre[1])],
        "radius": radius,
        "parts": parts.into_iter().map(|(_, p)| p).collect::<Vec<_>>(),
        "spawns": spawns,
        "count": count,
        "truncated": truncated,
        "ms": started.elapsed().as_millis() as u64,
    }))
}
