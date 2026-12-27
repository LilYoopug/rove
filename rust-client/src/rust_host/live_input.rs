//! Native `live_input_<verb>` requests (see live.rs) for the app's live input
//! (live_ops/input.rs, features wave A): what the input verbs need to read from
//! the world (the screen's inset and size, the cursor, the camera, the local
//! character, what a click at a point reaches, a path) and the two things they
//! do directly: Humanoid:MoveTo for walk-to (the classic click-to-move) and
//! typing into the focused TextBox. Keys and mouse buttons never come here:
//! they go through the `update` operation's input events, which game scripts
//! see like a real client's input.
use super::world::{self, WorldRef};
use mlua::{Lua, MultiValue, Value};
use serde_json::{json, Value as Json};
use std::cell::RefCell;

/// Where an app walk-to is heading (`me.walking` in world snapshots).
#[derive(Default)]
struct WalkMark(RefCell<Option<[f64; 3]>>);

pub fn request(lua: &Lua, world: &WorldRef, verb: &str, command: &Json) -> Result<Json, String> {
    let data = match verb {
        "metrics" => Ok(metrics(lua, world)),
        "hit" => hit(lua, world, command),
        "character" => Ok(character(lua, world)),
        "camera" => Ok(camera(lua, world)),
        "path" => path(lua, world, command),
        "move_to" => move_to(lua, world, command),
        "walk_mark" => {
            let target = command.get("target").and_then(vector3);
            walk_mark(lua, target);
            Ok(json!({}))
        }
        "player" => Ok(player(world, command["name"].as_str().unwrap_or_default())),
        "wheel_target" => {
            let (Some(x), Some(y)) = (command["x"].as_f64(), command["y"].as_f64()) else {
                return Err("A point needs x and y".into());
            };
            Ok(json!({"id": super::input_screen::wheel_target(world, [x, y])}))
        }
        "text" => {
            let text = command["text"].as_str().unwrap_or_default();
            super::input::type_text(lua, world, text).map(|typed| json!({"typed": typed})).map_err(|e| e.to_string())
        }
        _ => Err(format!("unsupported live request: input_{verb}")),
    }?;
    Ok(json!({"ok": true, "values": [], "data": data}))
}

/// The walk-to target the app set, for the world snapshot.
pub(super) fn walking(lua: &Lua) -> Option<[f64; 3]> {
    lua.app_data_ref::<WalkMark>().and_then(|mark| *mark.0.borrow())
}

fn walk_mark(lua: &Lua, target: Option<[f64; 3]>) {
    if lua.app_data_ref::<WalkMark>().is_none() {
        lua.set_app_data(WalkMark::default());
    }
    if let Some(mark) = lua.app_data_ref::<WalkMark>() {
        *mark.0.borrow_mut() = target;
    }
}

fn vector3(value: &Json) -> Option<[f64; 3]> {
    let v = value.get("$vector3").unwrap_or(value).as_array()?;
    if v.len() != 3 {
        return None;
    }
    let out = [v[0].as_f64()?, v[1].as_f64()?, v[2].as_f64()?];
    out.iter().all(|n| n.is_finite()).then_some(out)
}

fn metrics(lua: &Lua, ctx: &WorldRef) -> Json {
    let inset = super::input_screen::inset(ctx);
    let viewport = super::input_screen::viewport(ctx);
    let mouse = super::input::mouse_location(lua);
    json!({
        "inset": inset,
        "viewport": viewport,
        "mouse": [mouse[0] - inset[0], mouse[1] - inset[1]],
        "physics": crate::session_control::character_physics(),
        "mouse_locked": super::input::mouse_behavior(lua) != 0,
        "textbox": super::input::focused_textbox(ctx).is_some(),
        "character": local_humanoid(ctx).is_some(),
    })
}

/// What a press at `(x, y)` (GuiObject space) reaches: the GUI object that
/// takes it, the part under the cursor there, or nothing.
fn hit(lua: &Lua, ctx: &WorldRef, command: &Json) -> Result<Json, String> {
    let (Some(x), Some(y)) = (command["x"].as_f64(), command["y"].as_f64()) else {
        return Err("A point needs x and y".into());
    };
    let pick = pick_at(lua, ctx, [x, y]);
    Ok(json!({"target": super::input_screen::target(ctx, [x, y], pick)}))
}

/// The part under the cursor at a GuiObject-space point (Mouse.Target there).
fn pick_at(lua: &Lua, ctx: &WorldRef, point: [f64; 2]) -> Option<String> {
    let camera = super::camera::current_camera(ctx)?;
    let workspace = ctx.borrow().services.get("Workspace").cloned()?;
    let inset = super::input_screen::inset(ctx);
    let (origin, direction) =
        super::camera::screen_ray(lua, ctx, &camera, [point[0] + inset[0], point[1] + inset[1]], false).ok()?;
    // Mouse.Target's ray: nothing excluded (a real client's hits your own character too).
    super::geometry::pick_ray(ctx, &workspace, origin, direction, 1000., &[]).ok().flatten().map(|p| p.id)
}

fn local_player(ctx: &WorldRef) -> Option<String> {
    ctx.borrow().snapshot.get("local_player").and_then(Json::as_str).map(str::to_owned)
}

fn local_character(ctx: &WorldRef) -> Option<String> {
    let player = local_player(ctx)?;
    world::get_property(ctx, &player, "Character").ok()?["$ref"].as_str().map(str::to_owned)
}

fn local_humanoid(ctx: &WorldRef) -> Option<(String, String)> {
    let character = local_character(ctx)?;
    let humanoid = world::children(ctx, &character).into_iter().find(|c| world::is_a(ctx, c, "Humanoid"))?;
    Some((character, humanoid))
}

pub(super) fn root_part(ctx: &WorldRef, character: &str) -> Option<String> {
    let children = world::children(ctx, character);
    let named = |name: &str| {
        children.iter().find(|c| {
            ctx.borrow().nodes.header_name(c).as_deref() == Some(name) && world::is_a(ctx, c, "BasePart")
        }).cloned()
    };
    named("HumanoidRootPart")
        .or_else(|| world::get_property(ctx, character, "PrimaryPart").ok()?["$ref"].as_str().map(str::to_owned))
        .or_else(|| named("Torso"))
        .or_else(|| named("Head"))
}

pub(super) fn part_frame(ctx: &WorldRef, part: &str) -> Option<([f64; 3], [f64; 9])> {
    let frame = super::geometry::current_part_frame(&ctx.borrow(), part, true).ok()?;
    let ok = frame.position.iter().chain(frame.rotation.iter()).all(|n| n.is_finite());
    ok.then_some((frame.position, frame.rotation))
}

/// Degrees clockwise from -Z (seen from above) of a rotation's LookVector.
pub(super) fn yaw_of(rotation: &[f64; 9]) -> Option<f64> {
    let (x, z) = (-rotation[2], -rotation[8]);
    if x.hypot(z) < 1e-6 {
        return None;
    }
    Some(x.atan2(-z).to_degrees().rem_euclid(360.))
}

pub(super) fn camera_yaw(ctx: &WorldRef) -> Option<f64> {
    let camera = super::camera::current_camera(ctx)?;
    let frame = world::get_property(ctx, &camera, "CFrame").ok()?;
    let raw = frame.get("$cframe")?.as_object()?;
    let rotation: [f64; 9] = match raw.get("rotation") {
        Some(Json::Array(r)) if r.len() == 9 => std::array::from_fn(|i| r[i].as_f64().unwrap_or(0.)),
        _ => super::cframe::wire_rotation(raw)?,
    };
    yaw_of(&rotation)
}

/// The client's camera as a page drawing its own copy of it needs it (the 3D
/// view's Roblox camera, drive-map camera.ts): whether the PlayerModule's
/// ClassicCamera follows the local Humanoid (CameraType Custom, the subject
/// the Humanoid), its yaw and pitch (degrees), its distance from the Focus,
/// the field of view, the zoom limits and the mouse's lock (shift-lock and
/// first person lock it to the centre).
fn camera(lua: &Lua, ctx: &WorldRef) -> Json {
    let Some(camera) = super::camera::current_camera(ctx) else {
        return json!({"yaw": Json::Null});
    };
    let prop = |id: &str, key: &str| world::get_property(ctx, id, key).ok();
    let cframe = |value: Option<Json>| -> Option<([f64; 3], [f64; 9])> {
        let value = value?;
        let raw = value.get("$cframe")?.as_object()?;
        let position = raw.get("position")?.as_array().filter(|p| p.len() == 3)?;
        let position: [f64; 3] = std::array::from_fn(|i| position[i].as_f64().unwrap_or(f64::NAN));
        let rotation: [f64; 9] = match raw.get("rotation") {
            Some(Json::Array(r)) if r.len() == 9 => std::array::from_fn(|i| r[i].as_f64().unwrap_or(0.)),
            _ => super::cframe::wire_rotation(raw)?,
        };
        position.iter().chain(rotation.iter()).all(|n| n.is_finite()).then_some((position, rotation))
    };
    let frame = cframe(prop(&camera, "CFrame"));
    let focus = cframe(prop(&camera, "Focus")).map(|f| f.0);
    let camera_type = prop(&camera, "CameraType").and_then(|v| v["$enum"]["name"].as_str().map(str::to_owned));
    let humanoid = local_humanoid(ctx).map(|h| h.1);
    // As CameraSubject reads (camera.rs camera_subject): a live subject a script set, else the
    // local character's Humanoid.
    let subject = prop(&camera, "CameraSubject")
        .and_then(|v| v["$ref"].as_str().map(str::to_owned))
        .filter(|id| ctx.borrow().nodes.is_live(id))
        .or_else(|| humanoid.clone());
    let player = local_player(ctx);
    let number = |id: Option<&str>, key: &str| id.and_then(|id| prop(id, key)).and_then(|v| v.as_f64().or_else(|| v["$number"].as_f64()));
    let enum_of = |id: Option<&str>, key: &str| id.and_then(|id| prop(id, key)).and_then(|v| v["$enum"]["name"].as_str().map(str::to_owned));
    // LookVector = -(column 2) of the row-major rotation.
    let look = frame.map(|f| [-f.1[2], -f.1[5], -f.1[8]]);
    json!({
        "camera_type": camera_type,
        "subject_is_humanoid": subject.is_some() && subject == humanoid,
        "yaw": frame.and_then(|f| yaw_of(&f.1)),
        "pitch": look.map(|l| l[1].clamp(-1., 1.).asin().to_degrees()),
        "distance": frame.zip(focus).map(|(f, p)| ((f.0[0] - p[0]).powi(2) + (f.0[1] - p[1]).powi(2) + (f.0[2] - p[2]).powi(2)).sqrt()),
        "fov": number(Some(&camera), "FieldOfView"),
        "min_zoom": number(player.as_deref(), "CameraMinZoomDistance"),
        "max_zoom": number(player.as_deref(), "CameraMaxZoomDistance"),
        "camera_mode": enum_of(player.as_deref(), "CameraMode"),
        "mouse_lock_allowed": player.as_deref().and_then(|p| prop(p, "DevEnableMouseLock")).and_then(|v| v.as_bool()),
        "mouse_behavior": match super::input::mouse_behavior(lua) { 1 => "LockCenter", 2 => "LockCurrentPosition", _ => "Default" },
    })
}

fn method(lua: &Lua, ctx: &WorldRef, class: &str, id: &str, name: &str, args: Vec<Value>) -> mlua::Result<MultiValue> {
    let callback = ctx.borrow().methods.get(&(class, name)).cloned();
    match callback {
        Some(callback) => callback(lua, ctx, id, MultiValue::from_vec(args)),
        None => Err(mlua::Error::RuntimeError(format!("{class}:{name} is unavailable"))),
    }
}

fn enum_name(lua: &Lua, value: &Value) -> Option<String> {
    let encoded = super::values::to_json(lua, value).ok()?;
    encoded["$enum"]["name"].as_str().map(str::to_owned)
}

/// How many frames the root world has begun (RunService's frame count): live
/// input holds a press until the game's frames have seen it.
pub(crate) fn frame_count(ctx: &WorldRef) -> u64 {
    ctx.borrow().frame_clock.number.get().max(0) as u64
}

/// The local character as live input sees it, with what can keep it from
/// moving or jumping (for the page that drives it: a game that holds its
/// character still until its own menu is closed, an anchored root, a place
/// whose server moves the characters).
fn character(lua: &Lua, ctx: &WorldRef) -> Json {
    let Some((character, humanoid)) = local_humanoid(ctx) else {
        return json!({"humanoid": false});
    };
    let root = root_part(ctx, &character);
    let frame = root.as_deref().and_then(|r| part_frame(ctx, r));
    let number = |key: &str| world::get_property(ctx, &humanoid, key).ok().and_then(|v| v.as_f64());
    let flag = |id: &str, key: &str| world::get_property(ctx, id, key).ok().and_then(|v| v.as_bool());
    let state = method(lua, ctx, "Humanoid", &humanoid, "GetState", Vec::new())
        .ok()
        .and_then(|values| values.into_iter().next())
        .and_then(|value| enum_name(lua, &value));
    let workspace = ctx.borrow().services.get("Workspace").cloned();
    // Workspace.AuthorityMode Server (0): the server simulates every
    // character from the players' InputActions.
    let server_authority = workspace.as_deref().and_then(|ws| world::get_property(ctx, ws, "AuthorityMode").ok()).is_some_and(|mode| {
        mode.as_i64() == Some(0)
            || mode.as_str() == Some("Server")
            || mode["$enum"]["value"].as_i64() == Some(0)
            || mode["$enum"]["name"].as_str() == Some("Server")
    });
    let fallen_height = workspace.as_deref().and_then(|ws| {
        if flag(ws, "FallHeightEnabled") == Some(false) {
            return None;
        }
        // Roblox's default when the server sent none.
        match world::get_property(ctx, ws, "FallenPartsDestroyHeight") {
            Ok(Json::Null) | Err(_) => Some(-500.),
            Ok(height) => height.as_f64().or_else(|| height["$number"].as_f64()).filter(|h| h.is_finite()),
        }
    });
    let use_jump_power = flag(&humanoid, "UseJumpPower").unwrap_or(true);
    json!({
        "humanoid": true,
        "pos": frame.map(|f| f.0),
        "yaw": frame.and_then(|f| yaw_of(&f.1)),
        "health": number("Health"),
        "jump_power": number("JumpPower"),
        "jump_height": number("JumpHeight"),
        "use_jump_power": use_jump_power,
        "walk_speed": number("WalkSpeed"),
        "sitting": flag(&humanoid, "Sit").unwrap_or(false),
        "platform_stand": flag(&humanoid, "PlatformStand").unwrap_or(false),
        "anchored": root.as_deref().and_then(|r| flag(r, "Anchored")).unwrap_or(false),
        "server_authority": server_authority,
        "fallen_height": fallen_height,
        "state": state,
    })
}

/// A path for the local character to `to`, by the engine's own pathfinding
/// with ClickToMoveController's agent (radius 2, height 5, can jump).
fn path(lua: &Lua, ctx: &WorldRef, command: &Json) -> Result<Json, String> {
    let to = command.get("to").and_then(vector3).ok_or("A path needs a target position")?;
    let from = match command.get("from").and_then(vector3) {
        Some(from) => from,
        None => local_character(ctx)
            .and_then(|c| root_part(ctx, &c))
            .and_then(|r| part_frame(ctx, &r))
            .map(|f| f.0)
            .ok_or("Your character isn't in the world")?,
    };
    let options = lua.create_table().map_err(|e| e.to_string())?;
    let can_jump = local_humanoid(ctx)
        .and_then(|(_, h)| world::get_property(ctx, &h, "JumpPower").ok()?.as_f64())
        .is_none_or(|power| power > 0.);
    for (key, value) in [("AgentRadius", Value::Number(2.)), ("AgentHeight", Value::Number(5.)), ("AgentCanJump", Value::Boolean(can_jump))] {
        options.set(key, value).map_err(|e| e.to_string())?;
    }
    let params = super::pathfinding::navigation_parameters(ctx, Some(Value::Table(options))).map_err(|e| e.to_string())?;
    let (status, waypoints) = super::pathfinding::navigation_compute(ctx, &params, from, to);
    let points: Vec<Json> = waypoints
        .iter()
        .map(|w| json!([w.position[0], w.position[1], w.position[2], u8::from(w.action == "Jump")]))
        .collect();
    Ok(json!({"status": status, "waypoints": points}))
}

/// Humanoid:MoveTo(point) on the local character, like the classic
/// click-to-move (the server sees the walk as character physics).
fn move_to(lua: &Lua, ctx: &WorldRef, command: &Json) -> Result<Json, String> {
    let point = command.get("point").and_then(vector3).ok_or("MoveTo needs a point")?;
    let (_, humanoid) = local_humanoid(ctx).ok_or("Your character has no Humanoid")?;
    let target = super::values::from_json(lua, &json!({"$vector3": point})).map_err(|e| e.to_string())?;
    method(lua, ctx, "Humanoid", &humanoid, "MoveTo", vec![target]).map_err(|e| e.to_string())?;
    Ok(json!({}))
}

/// A player by name or display name (any case): its character's position.
fn player(ctx: &WorldRef, name: &str) -> Json {
    let wanted = name.trim().trim_start_matches('@').to_lowercase();
    let players = ctx.borrow().services.get("Players").cloned();
    let Some(players) = players else { return json!({"found": false}) };
    for id in world::children(ctx, &players) {
        if !world::is_a(ctx, &id, "Player") {
            continue;
        }
        let text = |key: &str| world::get_property(ctx, &id, key).ok().and_then(|v| v.as_str().map(str::to_lowercase));
        let matches = text("Name").is_some_and(|n| n == wanted) || text("DisplayName").is_some_and(|n| n == wanted);
        if !matches {
            continue;
        }
        let pos = world::get_property(ctx, &id, "Character").ok()
            .and_then(|c| c["$ref"].as_str().map(str::to_owned))
            .and_then(|c| root_part(ctx, &c))
            .and_then(|r| part_frame(ctx, &r))
            .map(|f| f.0);
        let local = local_player(ctx).as_deref() == Some(id.as_str());
        return json!({"found": true, "pos": pos, "local": local});
    }
    json!({"found": false})
}
