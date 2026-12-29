//! What a 0.751 client does about voice chat when it cannot speak or listen: the
//! eligibility answer of `VoiceChatService:IsVoiceEnabledForUserIdAsync`, the voice
//! settings reads it sends as it joins, and the audio listener its
//! `DefaultListenerLocation` CoreScript makes. Rove has no voice media; this is the part
//! of voice a script or Roblox's web services can see without it.
//!
//! Ground truth (real client 0.751, Mac, 28 Dec 2026; probes and logs kept in
//! ~/relcheck/voice-p0):
//! - `IsVoiceEnabledForUserIdAsync` (sub_103A14184 in IDA, and a real-client probe): the
//!   `User` argument is cast like any reflected parameter; an id of 0 or below answers
//!   false at once; then a cached answer for that id; with no LocalPlayer it errors
//!   "...is not available in edit mode"; another player's id errors "...cannot access
//!   eligibility info for other users"; the local player's id sends
//!   `GET https://voice.roblox.com/v1/settings`, yields, and answers `isVoiceEnabled`,
//!   which it keeps for the rest of the session. A reply without that boolean errors
//!   "VoiceChatExtension:IsVoiceEnabledForUserIdAsync() voice settings returned invalid
//!   response.".
//! - At join, in places with voice and without (Crossroads, Brookhaven), about half a
//!   second after the replicator starts, the client's voice CoreScripts send
//!   `GET https://voice.roblox.com//v1/settings/verify/show-age-verification-overlay/
//!   <universeId>?placeId=<placeId>` (the double slash is the client's), then two
//!   `GET https://voice.roblox.com/v1/settings` together: CoreVoiceManager's own and the
//!   engine's `IsVoiceEnabledForUserIdAsync` for the local player, whose answer is the
//!   cached one a script gets later without yielding.
//! - `CoreScripts/DefaultListenerLocation` (run by StarterScript once LocalPlayer exists;
//!   the engine feature SoundServiceControlsDefaultListenerLocation is on) follows only
//!   `SoundService.DefaultListenerLocation`, `VoiceChatService.UseAudioApi` and
//!   `VoiceChatService.EnableDefaultVoice`, never the user's eligibility. `LISTENER`
//!   below does what it does, written for Rove.
use super::client_data;
use super::web_lookup::{Request, Start};
use super::world::{self, WorldRef};
use mlua::{Lua, MultiValue, Value};
use serde_json::Value as Json;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

const SETTINGS: &str = "/v1/settings";
/// What the voice suspension notice posts once the person has seen it (voice send only).
pub(crate) const INFORMED_OF_BAN: &str = "/v1/moderation/informed-of-ban";
const OVERLAY: &str = "//v1/settings/verify/show-age-verification-overlay/";
/// The overlay read leaves about 0.3 s before the two settings reads on a real client.
const SETTINGS_AFTER_OVERLAY: Duration = Duration::from_millis(300);

const METHOD: &str = "VoiceChatService:IsVoiceEnabledForUserIdAsync()";

/// The voice.roblox.com paths the session may read for the local player.
pub(crate) fn allowed_path(path: &str) -> bool {
    if path == SETTINGS {
        return true;
    }
    let Some((universe, place)) = path.strip_prefix(OVERLAY).and_then(|rest| rest.split_once("?placeId=")) else {
        return false;
    };
    let decimal = |s: &str| !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit());
    decimal(universe) && decimal(place)
}

/// The join reads' answer for the local player, filled by their thread: isVoiceEnabled
/// and the whole settings row (voice send reads isBanned and its details from it).
type JoinReply = Arc<OnceLock<Option<bool>>>;
type JoinRow = Arc<OnceLock<Json>>;

#[derive(Default)]
struct VoiceState {
    /// `IsVoiceEnabledForUserIdAsync`'s answers by UserId, kept for the session.
    cache: HashMap<i64, bool>,
    /// The join reads: started for this local player, and their reply.
    join: Option<(i64, JoinReply)>,
    /// The engine's join read's settings row and when it arrived.
    join_row: Option<JoinRow>,
    listener_started: bool,
}

type StateRef = Rc<RefCell<VoiceState>>;

fn state(lua: &Lua) -> StateRef {
    if let Some(state) = lua.app_data_ref::<StateRef>() {
        return state.clone();
    }
    let state = StateRef::default();
    lua.set_app_data(state.clone());
    state
}

fn err(message: String) -> mlua::Error {
    mlua::Error::RuntimeError(message)
}

fn answer(value: bool) -> MultiValue {
    MultiValue::from_vec(vec![Value::Boolean(value)])
}

/// `VoiceChatService:IsVoiceEnabledForUserIdAsync(userId)` on a client.
pub(super) fn is_voice_enabled_start(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> mlua::Result<Start> {
    let user = super::services::user_argument(lua, ctx, args.front())? as i64;
    if user <= 0 {
        return Ok(Start::Ready(answer(false)));
    }
    absorb_join_reply(lua);
    if let Some(&cached) = state(lua).borrow().cache.get(&user) {
        return Ok(Start::Ready(answer(cached)));
    }
    let Some(local) = super::services::player_user_id_of_local(ctx) else {
        return Err(err(format!("{METHOD} is not available in edit mode")));
    };
    if local != user {
        return Err(err(format!("{METHOD} cannot access eligibility info for other users")));
    }
    // Without the session's account (a snapshot run, the offline sandbox) there is no one
    // to ask: the local player is not voice enabled, as Rove always answered.
    let Some((generation, _)) = client_data::award_reader(lua) else {
        return Ok(Start::Ready(answer(false)));
    };
    Ok(Start::Fetch(Request::VoiceGet(generation, SETTINGS.into()), Rc::new(move |lua, reply| {
        let reply = reply?;
        match reply.get("isVoiceEnabled").and_then(Json::as_bool) {
            Some(enabled) => {
                state(lua).borrow_mut().cache.insert(user, enabled);
                Ok(answer(enabled))
            }
            None => Err(err(
                "VoiceChatExtension:IsVoiceEnabledForUserIdAsync() voice settings returned invalid response.".into(),
            )),
        }
    })))
}

/// The local player's voice eligibility once the settings read has answered (None before).
pub(crate) fn cached_enabled(lua: &Lua, user: i64) -> Option<bool> {
    absorb_join_reply(lua);
    state(lua).borrow().cache.get(&user).copied()
}

/// The engine's join-time `/v1/settings` row (None until it answered).
#[cfg_attr(not(feature = "voice-listen-core"), allow(dead_code))]
pub(crate) fn join_settings(lua: &Lua) -> Option<Json> {
    state(lua).borrow().join_row.as_ref().and_then(|r| r.get().cloned())
}

/// The join reads' answer becomes the cached one, as the engine's own call leaves it.
fn absorb_join_reply(lua: &Lua) {
    let state = state(lua);
    let mut state = state.borrow_mut();
    let Some((user, Some(enabled))) = state.join.as_ref().map(|(user, reply)| (*user, reply.get().copied().flatten())) else {
        return;
    };
    state.cache.entry(user).or_insert(enabled);
}

fn game_id(ctx: &WorldRef, key: &str) -> i64 {
    let game = world::preferred_game(&ctx.borrow());
    game.and_then(|id| world::get_property(ctx, &id, key).ok())
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|n| n as i64)))
        .unwrap_or_default()
}

/// Once a frame, before Heartbeat: start the join reads and the listener script once the
/// local player exists, and take in the reads' answer.
pub(crate) fn step(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    if world::uses_actor_namespace(ctx) {
        return Ok(());
    }
    let Some(user) = super::services::player_user_id_of_local(ctx).filter(|user| *user > 0) else {
        return Ok(());
    };
    let state = state(lua);
    let (join_started, listener_started) = {
        let s = state.borrow();
        (s.join.as_ref().is_some_and(|(started, _)| *started == user), s.listener_started)
    };
    if !join_started {
        if let Some((_, reader)) = client_data::award_reader(lua) {
            let reply = JoinReply::default();
            let row = JoinRow::default();
            start_join_reads(reader, game_id(ctx, "GameId"), game_id(ctx, "PlaceId"), reply.clone(), row.clone());
            let mut s = state.borrow_mut();
            s.join = Some((user, reply));
            s.join_row = Some(row);
        }
    }
    absorb_join_reply(lua);
    // Its listener goes under the camera, so it waits until the camera is the one
    // the client keeps (Rove's own join camera is replaced by the place's).
    if !listener_started && super::camera::settled_camera(ctx).is_some() {
        state.borrow_mut().listener_started = true;
        start_listener(lua)?;
    }
    Ok(())
}

fn start_join_reads(reader: Arc<dyn client_data::BadgeAwardReader>, universe: i64, place: i64, reply: JoinReply, row: JoinRow) {
    let spawned = std::thread::Builder::new().name("rove-voice-settings".into()).spawn(move || {
        if universe > 0 && place > 0 {
            let _ = reader.voice_get(&format!("{OVERLAY}{universe}?placeId={place}"));
            std::thread::sleep(SETTINGS_AFTER_OVERLAY);
        }
        // CoreVoiceManager's read goes out beside the engine's; only the engine's answer
        // is kept (it is the one IsVoiceEnabledForUserIdAsync caches).
        let manager = reader.clone();
        let _ = std::thread::Builder::new().name("rove-voice-settings".into()).spawn(move || {
            let _ = manager.voice_get(SETTINGS);
        });
        let got = reader.voice_get(SETTINGS).ok();
        let enabled = got.as_ref().and_then(|r| r.get("isVoiceEnabled").and_then(Json::as_bool));
        if let Some(r) = got {
            let _ = row.set(r);
        }
        let _ = reply.set(enabled);
    });
    if spawned.is_err() {
        eprintln!("rove: could not start the voice settings reads");
    }
}

/// What `CoreScripts/DefaultListenerLocation` does: give the client an AudioListener
/// wired to an AudioDeviceOutput when SoundService.DefaultListenerLocation asks for one,
/// and, in a place on the audio API with default voice, the listener under the camera.
/// It runs once, then again whenever one of the three properties changes, until it has
/// made a listener. (Rove's own text; the client's script is Roblox's.)
const LISTENER: &str = r#"
local SoundService = game:GetService("SoundService")
local VoiceChatService = game:GetService("VoiceChatService")
local Players = game:GetService("Players")
local RunService = game:GetService("RunService")
local localPlayer = Players.LocalPlayer
local Location = Enum.ListenerLocation

local function wire(source, target)
	local w = Instance.new("Wire")
	w.SourceInstance = source
	w.TargetInstance = target
	w.Parent = source
	return w
end

local function mainOutput()
	local output = SoundService:FindFirstChildWhichIsA("AudioDeviceOutput", true)
	if not output then
		output = Instance.new("AudioDeviceOutput")
		output.Parent = SoundService
	end
	return output
end

local function listenOnCharacter(character)
	local host = character.PrimaryPart
	if not host then
		character:GetPropertyChangedSignal("PrimaryPart"):Once(function()
			listenOnCharacter(character)
		end)
		return
	end
	local attachment = Instance.new("Attachment")
	local function face()
		local camera = workspace.CurrentCamera
		if camera then
			local rotation = camera.CFrame.Rotation
			attachment.WorldAxis = rotation.XVector
			attachment.WorldSecondaryAxis = rotation.YVector
		end
	end
	face()
	local listener = Instance.new("AudioListener")
	listener.Parent = attachment
	attachment.Parent = host
	wire(listener, mainOutput())
	local stepping = RunService.Heartbeat:Connect(face)
	local watching
	watching = attachment.AncestryChanged:Connect(function()
		if not attachment:IsDescendantOf(game) then
			stepping:Disconnect()
			watching:Disconnect()
		end
	end)
end

local made = false
local function update()
	local location = SoundService.DefaultListenerLocation
	if made or location == Location.None then
		return
	end
	if location == Location.Character then
		if localPlayer.Character then
			listenOnCharacter(localPlayer.Character)
		end
		localPlayer.CharacterAdded:Connect(listenOnCharacter)
	elseif location == Location.Camera then
		local output = mainOutput()
		local listener = Instance.new("AudioListener")
		listener.Parent = workspace.CurrentCamera
		wire(listener, output)
	elseif location == Location.Default
		and VoiceChatService.UseAudioApi == Enum.AudioApiRollout.Enabled
		and VoiceChatService.EnableDefaultVoice
	then
		local listener = Instance.new("AudioListener")
		listener.Parent = workspace.CurrentCamera
		local w = Instance.new("Wire")
		w.Parent = listener
		local output = Instance.new("AudioDeviceOutput")
		output.Parent = w
		w.SourceInstance = listener
		w.TargetInstance = output
	else
		return
	end
	made = true
end

update()
SoundService:GetPropertyChangedSignal("DefaultListenerLocation"):Connect(update)
VoiceChatService:GetPropertyChangedSignal("UseAudioApi"):Connect(update)
VoiceChatService:GetPropertyChangedSignal("EnableDefaultVoice"):Connect(update)
"#;

fn start_listener(lua: &Lua) -> mlua::Result<()> {
    let script = lua.load(LISTENER).set_name("=CoreScripts/DefaultListenerLocation").into_function()?;
    if let Err(error) = script.call::<()>(()) {
        // A CoreScript's error never reaches the game; neither does this one.
        eprintln!("rove: the default listener script failed: {error}");
    }
    Ok(())
}

#[cfg(test)]
#[path = "voice_chat_tests.rs"]
mod tests;
