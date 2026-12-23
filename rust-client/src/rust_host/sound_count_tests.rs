//! A real client keeps Sound transport state for any number of Sounds: no
//! Sound method or property write fails because many Sounds exist or play.

use super::*;
use crate::animation_assets::{AnimationBackend, AssetError};
use crate::rust_host::{self, scheduler};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// One second of 48 kHz mono 16-bit PCM.
fn tone() -> Vec<u8> {
    let samples = 48_000u32;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((36 + samples * 2).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(48_000u32.to_le_bytes());
    bytes.extend(96_000u32.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend((samples * 2).to_le_bytes());
    bytes.extend(std::iter::repeat_n(0u8, samples as usize * 2));
    bytes
}

/// Every `rbxassetid://9xxx` is the same short tone; anything else is missing.
struct Tones;
impl AnimationBackend for Tones {
    fn load(&self, _: &str) -> Result<Json, AssetError> {
        Err(AssetError::LocalUnavailable)
    }
    fn content_bytes(&self, reference: &str) -> Result<Vec<u8>, AssetError> {
        if reference.starts_with("rbxassetid://9") { Ok(tone()) } else { Err(AssetError::LocalUnavailable) }
    }
}

/// Steps until no Sound waits on its decoder.
fn settle(lua: &Lua, ctx: &WorldRef, s: &scheduler::SchedulerRef) {
    for _ in 0..500 {
        super::step(lua, ctx, 0.).unwrap();
        pump(lua, s);
        if !ensure_store(lua).sounds.iter().any(|s| s.mixer_pending || s.pending.is_some() || s.pending_action.is_some())
            && sound_loading::idle(lua)
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("sounds never loaded");
}

fn setup(extra: Vec<Json>) -> (Lua, WorldRef, scheduler::SchedulerRef) {
    let lua = Lua::new();
    let mut nodes = vec![
        json!({"id":"game","name":"game","class_name":"DataModel","parent":null,"properties":{}}),
        json!({"id":"ws","name":"Workspace","class_name":"Workspace","parent":"game","properties":{}}),
        json!({"id":"ss","name":"SoundService","class_name":"SoundService","parent":"game","properties":{}}),
    ];
    nodes.extend(extra);
    let snapshot = json!({"version":1,"sequence":0,
        "services":{"Workspace":"ws","SoundService":"ss"},"nodes":nodes});
    let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&snapshot, None).unwrap()));
    let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &scheduler).unwrap();
    rust_host::install_bindings(&lua, &ctx).unwrap();
    lua.set_app_data(Arc::new(Tones) as Arc<dyn AnimationBackend>);
    (lua, ctx, scheduler)
}

fn pump(lua: &Lua, s: &scheduler::SchedulerRef) {
    let report = scheduler::step(lua, s, Instant::now() + Duration::from_millis(100), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

#[test]
fn script_played_sounds_past_old_voice_cap_keep_state() {
    let (lua, ctx, scheduler) = setup(Vec::new());
    lua.load(r#"
        audio = game:GetService("SoundService")
        sounds = {}
        for i = 1, 700 do
            local s = Instance.new("Sound", audio)
            s.SoundId = "rbxassetid://" .. (9000 + i % 3)
            s.Looped = true
            s:Play()
            sounds[i] = s
        end
        for i = 1, 700 do sounds[i]:Pause(); sounds[i]:Resume() end
        sounds[700].TimePosition = 1
        sounds[700].Playing = false
        sounds[700].Playing = true
        sounds[700]:Stop()
    "#).exec().unwrap();
    settle(&lua, &ctx, &scheduler);
    super::step(&lua, &ctx, 0.1).unwrap();
    lua.load(r#"
        for i = 1, 699 do
            assert(sounds[i].IsPlaying and sounds[i].IsLoaded and sounds[i].TimePosition > 0, i)
        end
        assert(not sounds[700].IsPlaying)
    "#).exec().unwrap();
    assert_eq!(ensure_store(&lua).sounds.len(), 699);
    // Destroyed Sounds release their transport state.
    lua.load("for _, s in sounds do s:Destroy() end sounds = nil").exec().unwrap();
    super::step(&lua, &ctx, 0.1).unwrap();
    assert_eq!(ensure_store(&lua).sounds.len(), 0);
}

#[test]
fn replicated_playing_sounds_past_old_voice_cap_are_all_tracked() {
    let sounds = (0..600)
        .map(|i| json!({"id":format!("snd{i:04}"),"name":"Sound","class_name":"Sound","parent":"ws",
            "properties":{"Playing":true,"Looped":true,"SoundId":"rbxassetid://9100"}}))
        .collect();
    let (lua, ctx, scheduler) = setup(sounds);
    settle(&lua, &ctx, &scheduler);
    assert_eq!(ensure_store(&lua).sounds.len(), 600);
    lua.load(r#"
        local last = workspace:GetChildren()
        for _, s in last do if s:IsA("Sound") then assert(s.IsPlaying, s:GetFullName()) end end
        local n = 0
        for _, s in last do if s:IsA("Sound") then s:Play(); n += 1 end end
        assert(n == 600, n)
        local extra = Instance.new("Sound", workspace)
        extra:Play()
    "#).exec().unwrap();
    assert_eq!(ensure_store(&lua).sounds.len(), 601);
}

#[test]
fn sound_methods_ignore_extra_arguments() {
    let (lua, _ctx, _scheduler) = setup(Vec::new());
    lua.load(r#"
        local s = Instance.new("Sound", workspace)
        s:Play(1)
        s:Pause(true, "x")
        s:Resume(s)
        s:Stop(0)
    "#).exec().unwrap();
}

#[test]
fn sound_time_and_speed_writes_clamp_instead_of_throwing() {
    let (lua, _ctx, _scheduler) = setup(Vec::new());
    lua.load(r#"
        local s = Instance.new("Sound", workspace)
        s.TimePosition = -5
        assert(s.TimePosition == 0, s.TimePosition)
        s.TimePosition = 1e9
        assert(s.TimePosition == 86400, s.TimePosition)
        s.PlaybackSpeed = -1
        assert(s.PlaybackSpeed == 0, s.PlaybackSpeed)
        -- Real 0.751 client: PlaybackSpeed is held to 0..20 and NaN leaves a value.
        s.PlaybackSpeed = 1e9
        assert(s.PlaybackSpeed == 20, s.PlaybackSpeed)
        s.TimePosition = 0/0
        assert(s.TimePosition == 86400, s.TimePosition)
        s.TimePosition = math.huge
        assert(s.TimePosition == 86400, s.TimePosition)
        s.Volume = math.huge
        assert(s.Volume == 10, s.Volume)
        s.Volume = 0/0
        assert(s.Volume == 10, s.Volume)
        local ok, e = pcall(function() s.IsPlaying = true end)
        assert(not ok and e:find("Unable to assign property IsPlaying. Property is read only", 1, true), e)
        s:Destroy()
        s.TimePosition = -1
        s.PlaybackSpeed = math.huge
    "#).exec().unwrap();
}

/// Every tracked entry is reachable through the id index.
fn assert_index_consistent(lua: &Lua) {
    let store = ensure_store(lua);
    for (i, s) in store.sounds.iter().enumerate() {
        if !s.id.is_empty() {
            assert_eq!(store.find_sound(s.world_key, &s.id), Some(i), "{}", s.id);
        }
    }
}

#[test]
fn sound_index_survives_pruning_a_crowd() {
    let sounds = (0..800)
        .map(|i| json!({"id":format!("snd{i:04}"),"name":"Sound","class_name":"Sound","parent":"ws",
            "properties":{"Playing":true,"Looped":true,"SoundId":"rbxassetid://9100"}}))
        .collect();
    let (lua, ctx, scheduler) = setup(sounds);
    settle(&lua, &ctx, &scheduler);
    assert_index_consistent(&lua);
    // Free every other entry, then make sure the survivors keep their state.
    lua.load(r#"
        local kids = {}
        for _, s in workspace:GetChildren() do if s:IsA("Sound") then table.insert(kids, s) end end
        table.sort(kids, function(a, b) return a:GetDebugId() < b:GetDebugId() end)
        for i, s in kids do if i % 2 == 0 then s:Destroy() end end
    "#).exec().unwrap();
    super::step(&lua, &ctx, 0.25).unwrap();
    assert_eq!(ensure_store(&lua).sounds.len(), 400);
    assert_index_consistent(&lua);
    lua.load(r#"
        for _, s in workspace:GetChildren() do
            if not s:IsA("Sound") then continue end
            assert(s.IsPlaying and s.TimePosition > 0, s.TimePosition)
        end
        Instance.new("Sound", workspace):Play()
    "#).exec().unwrap();
    assert_eq!(ensure_store(&lua).sounds.len(), 401);
    assert_index_consistent(&lua);
}

#[test]
fn sound_state_keeps_worlds_apart_when_ids_match() {
    let node = json!({"id":"same","name":"Sound","class_name":"Sound","parent":"ws","properties":{}});
    let (lua, ctx, _scheduler) = setup(vec![node.clone()]);
    let snapshot = json!({"version":1,"sequence":0,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","name":"game","class_name":"DataModel","parent":null,"properties":{}},
        {"id":"ws","name":"Workspace","class_name":"Workspace","parent":"game","properties":{}},
        node]});
    let other = Rc::new(RefCell::new(world::World::from_snapshot(&snapshot, None).unwrap()));
    let a = sound_state(&lua, &ctx, "same").unwrap();
    let b = sound_state(&lua, &other, "same").unwrap();
    assert_ne!(a, b);
    assert_eq!(sound_state(&lua, &ctx, "same").unwrap(), a);
    assert_eq!(sound_state(&lua, &other, "same").unwrap(), b);
    assert_eq!(ensure_store(&lua).sounds.len(), 2);
}
