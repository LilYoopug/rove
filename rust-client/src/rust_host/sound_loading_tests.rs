//! Sound load state against Roblox's client (0.751): a Sound in the
//! DataModel loads its asset unplayed, one outside never does, a held
//! SoundId loads at once, and leaving, renaming or Destroy unloads.

use super::*;
use crate::animation_assets::{AnimationBackend, AssetError};
use crate::rust_host::{self, scheduler};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// `seconds` of 8 kHz mono 16-bit PCM.
fn wav(seconds: f64) -> Vec<u8> {
    let samples = (8_000. * seconds) as u32;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((36 + samples * 2).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(8_000u32.to_le_bytes());
    bytes.extend(16_000u32.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend((samples * 2).to_le_bytes());
    bytes.extend(std::iter::repeat_n(0u8, samples as usize * 2));
    bytes
}

/// `rbxassetid://7N` is N/4 seconds long; anything else fails. Counts fetches.
struct Clips(Arc<AtomicUsize>);
impl AnimationBackend for Clips {
    fn load(&self, _: &str) -> Result<Json, AssetError> {
        Err(AssetError::LocalUnavailable)
    }
    fn content_bytes(&self, reference: &str) -> Result<Vec<u8>, AssetError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let n = reference.strip_prefix("rbxassetid://7").and_then(|n| n.parse::<u32>().ok());
        n.filter(|n| *n > 0).map(|n| wav(n as f64 / 4.)).ok_or(AssetError::LocalUnavailable)
    }
}

struct Session {
    lua: Lua,
    ctx: WorldRef,
    scheduler: scheduler::SchedulerRef,
    fetches: Arc<AtomicUsize>,
}

fn setup(extra: Vec<Json>) -> Session {
    let lua = Lua::new();
    let mut nodes = vec![
        json!({"id":"game","name":"game","class_name":"DataModel","parent":null,"properties":{}}),
        json!({"id":"ws","name":"Workspace","class_name":"Workspace","parent":"game","properties":{}}),
        json!({"id":"rs","name":"ReplicatedStorage","class_name":"ReplicatedStorage","parent":"game","properties":{}}),
        json!({"id":"ss","name":"SoundService","class_name":"SoundService","parent":"game","properties":{}}),
        json!({"id":"log","name":"LogService","class_name":"LogService","parent":"game","properties":{}}),
        json!({"id":"cp","name":"ContentProvider","class_name":"ContentProvider","parent":"game","properties":{}}),
    ];
    nodes.extend(extra);
    let snapshot = json!({"version":1,"sequence":0,
        "services":{"Workspace":"ws","ReplicatedStorage":"rs","SoundService":"ss","LogService":"log",
            "ContentProvider":"cp"},
        "nodes":nodes});
    let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&snapshot, None).unwrap()));
    let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &scheduler).unwrap();
    rust_host::install_bindings(&lua, &ctx).unwrap();
    let fetches = Arc::new(AtomicUsize::new(0));
    lua.set_app_data(Arc::new(Clips(fetches.clone())) as Arc<dyn AnimationBackend>);
    Session { lua, ctx, scheduler, fetches }
}

impl Session {
    fn run(&self, code: &str) {
        self.lua.load(code).exec().unwrap();
        self.pump();
    }
    fn pump(&self) {
        let report = scheduler::step(&self.lua, &self.scheduler,
            Instant::now() + Duration::from_millis(100), Duration::from_millis(100));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    fn frame(&self) {
        super::super::step(&self.lua, &self.ctx, 0.).unwrap();
        self.pump();
    }
    fn eval<T: mlua::FromLua>(&self, code: &str) -> T {
        self.lua.load(code).eval().unwrap()
    }
    /// Frames until `code` is true (fetches finish on workers).
    fn until(&self, code: &str) {
        for _ in 0..2000 {
            self.frame();
            if self.eval::<bool>(code) {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("never: {code}");
    }
    /// Frames until no fetch is outstanding.
    fn settle(&self) {
        for _ in 0..2000 {
            self.frame();
            let idle = self.lua.app_data_ref::<Loads>()
                .is_none_or(|s| s.jobs.is_empty() && s.queue.is_empty());
            if idle {
                self.frame();
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("fetches never finished");
    }
}

fn sound(id: &str, parent: &str, uri: &str) -> Json {
    json!({"id":id,"name":"Sound","class_name":"Sound","parent":parent,"properties":{"SoundId":uri}})
}

#[test]
fn unplayed_sound_in_the_data_model_loads_with_its_length() {
    let s = setup(vec![
        json!({"id":"owl","name":"OwlSound","class_name":"Folder","parent":"rs","properties":{}}),
        sound("hoot", "owl", "rbxassetid://76"),
    ]);
    s.run(r#"
        hoot = game:GetService("ReplicatedStorage").OwlSound.Sound
        seen = {}
        hoot.Changed:Connect(function(p) table.insert(seen, p) end)
        hoot.Loaded:Connect(function(id) table.insert(seen, "Loaded " .. id) end)
        before = {hoot.IsLoaded, hoot.TimeLength}
    "#);
    assert_eq!(s.eval::<String>("tostring(before[1]) .. ' ' .. before[2]"), "false 0");
    s.until("hoot.IsLoaded");
    assert_eq!(s.eval::<f64>("hoot.TimeLength"), 1.5);
    assert_eq!(s.eval::<bool>("hoot.IsPlaying or hoot.TimePosition ~= 0"), false);
    s.frame();
    assert_eq!(s.eval::<String>("table.concat(seen, ',')"), "IsLoaded,TimeLength,Loaded rbxassetid://76");
}

#[test]
fn sound_outside_the_data_model_never_loads_even_playing() {
    let s = setup(Vec::new());
    s.run(r#"
        loose = Instance.new("Sound")
        loose.SoundId = "rbxassetid://74"
        played = 0
        loose.Played:Connect(function() played += 1 end)
        loose:Play()
    "#);
    for _ in 0..30 {
        s.frame();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        s.eval::<String>("tostring(loose.IsLoaded) .. tostring(loose.IsPlaying) .. loose.TimeLength .. loose.TimePosition .. played"),
        "falsetrue000"
    );
    assert_eq!(s.fetches.load(Ordering::SeqCst), 0);
    s.run("loose.Parent = workspace");
    s.until("loose.IsLoaded");
    assert_eq!(s.eval::<f64>("loose.TimeLength"), 1.0);
    super::super::step(&s.lua, &s.ctx, 0.25).unwrap();
    s.pump();
    assert!(s.eval::<f64>("loose.TimePosition") > 0.);
}

#[test]
fn same_soundid_text_held_by_a_loaded_sound_loads_at_once() {
    let s = setup(vec![sound("first", "ws", "rbxassetid://72")]);
    s.until("workspace.Sound.IsLoaded");
    // Loaded fires with the load's own signals, before the Parent change
    // that caused it (Roblox's client signals IsLoaded, TimeLength, Parent).
    s.run(r#"
        same = Instance.new("Sound")
        same.SoundId = "rbxassetid://72"
        order = {}
        same.Changed:Connect(function(p) table.insert(order, p) end)
        same.Loaded:Connect(function() table.insert(order, "Loaded") end)
        same.Parent = workspace
        now = {same.IsLoaded, same.TimeLength}
        other = Instance.new("Sound")
        other.SoundId = "http://www.roblox.com/asset/?id=72"
        other.Parent = workspace
        otherNow = other.IsLoaded
    "#);
    assert_eq!(s.eval::<String>("tostring(now[1]) .. ' ' .. now[2]"), "true 0.5");
    s.frame();
    assert_eq!(s.eval::<String>("table.concat(order, ',')"), "IsLoaded,TimeLength,Loaded,Parent");
    // Another form of the same asset is not held text: it loads a frame
    // later, from the fetch already made.
    assert!(!s.eval::<bool>("otherNow"));
    s.until("other.IsLoaded");
    assert_eq!(s.eval::<f64>("other.TimeLength"), 0.5);
    assert_eq!(s.fetches.load(Ordering::SeqCst), 1);
}

#[test]
fn soundid_change_unparent_and_destroy_unload_before_their_signal() {
    let s = setup(vec![sound("a", "ws", "rbxassetid://71"), sound("b", "rs", "rbxassetid://73")]);
    s.until("workspace.Sound.IsLoaded and game.ReplicatedStorage.Sound.IsLoaded");
    s.run(r#"
        a = workspace.Sound
        order = {}
        a.Changed:Connect(function(p) table.insert(order, p) end)
        a.Loaded:Connect(function() table.insert(order, "Loaded") end)
        function take() local text = table.concat(order, ",") table.clear(order) return text end
        a.SoundId = "rbxassetid://73" -- held by the other Sound
        now = tostring(a.IsLoaded) .. " " .. a.TimeLength
    "#);
    assert_eq!(s.eval::<String>("now"), "true 0.75");
    s.frame();
    assert_eq!(s.eval::<String>("take()"), "IsLoaded,IsLoaded,TimeLength,Loaded,SoundId,AudioContent");

    s.run(r#"a.SoundId = "rbxassetid://75" now = tostring(a.IsLoaded) .. " " .. a.TimeLength"#);
    assert_eq!(s.eval::<String>("now"), "false 0");
    s.frame();
    s.until("a.IsLoaded");
    assert_eq!(s.eval::<f64>("a.TimeLength"), 1.25);
    s.frame();
    assert_eq!(s.eval::<String>("take()"), "IsLoaded,SoundId,AudioContent,IsLoaded,TimeLength,Loaded");

    // Out of the DataModel and back: the Sound still holds its asset.
    s.run(r#"a.Parent = nil now = tostring(a.IsLoaded) .. " " .. a.TimeLength"#);
    assert_eq!(s.eval::<String>("now"), "false 0");
    s.run(r#"a.Parent = workspace now = tostring(a.IsLoaded) .. " " .. a.TimeLength"#);
    assert_eq!(s.eval::<String>("now"), "true 1.25");
    s.frame();
    assert_eq!(s.eval::<String>("take()"), "IsLoaded,Parent,IsLoaded,TimeLength,Loaded,Parent");

    s.run(r#"a.SoundId = "" now = tostring(a.IsLoaded) .. " " .. a.TimeLength"#);
    assert_eq!(s.eval::<String>("now"), "false 0");
    s.frame();
    assert_eq!(s.eval::<String>("take()"), "IsLoaded,SoundId,AudioContent");

    s.run(r#"
        b = game.ReplicatedStorage.Sound
        b.Changed:Connect(function(p) table.insert(order, p) end)
        b:Destroy()
        now = tostring(b.IsLoaded) .. " " .. b.TimeLength
    "#);
    assert_eq!(s.eval::<String>("now"), "false 0");
    s.frame();
    assert_eq!(s.eval::<String>("take()"), "IsLoaded,Parent");
    // With the last holder gone, the same text loads from the fetch made
    // earlier, a frame later.
    s.run(r#"
        c = Instance.new("Sound")
        c.SoundId = "rbxassetid://73"
        c.Parent = workspace
        now = tostring(c.IsLoaded)
    "#);
    assert_eq!(s.eval::<String>("now"), "false");
    s.until("c.IsLoaded");
    assert_eq!(s.fetches.load(Ordering::SeqCst), 3);
}

#[test]
fn clone_of_a_loaded_sound_loads_when_parented() {
    let s = setup(vec![sound("a", "ws", "rbxassetid://72")]);
    s.until("workspace.Sound.IsLoaded");
    s.run(r#"
        copy = workspace.Sound:Clone()
        loose = tostring(copy.IsLoaded) .. " " .. copy.TimeLength
        copy.Parent = game.ReplicatedStorage
        now = tostring(copy.IsLoaded) .. " " .. copy.TimeLength
    "#);
    assert_eq!(s.eval::<String>("loose"), "false 0");
    assert_eq!(s.eval::<String>("now"), "true 0.5");
}

#[test]
fn play_before_load_plays_at_zero_until_loaded_then_ends() {
    let s = setup(Vec::new());
    s.run(r#"
        clip = Instance.new("Sound")
        clip.SoundId = "rbxassetid://71"
        clip.Parent = workspace
        events = {}
        clip.Played:Connect(function() table.insert(events, "Played " .. tostring(clip.IsLoaded)) end)
        clip.Ended:Connect(function() table.insert(events, "Ended") end)
        clip:Play()
        now = tostring(clip.IsPlaying) .. tostring(clip.Playing) .. tostring(clip.IsLoaded)
    "#);
    assert_eq!(s.eval::<String>("now"), "truetruefalse");
    assert_eq!(s.eval::<String>("table.concat(events, ',')"), "Played false");
    super::super::step(&s.lua, &s.ctx, 0.1).unwrap();
    s.pump();
    if !s.eval::<bool>("clip.IsLoaded") {
        assert_eq!(s.eval::<f64>("clip.TimePosition"), 0.);
    }
    s.until("clip.IsLoaded");
    super::super::step(&s.lua, &s.ctx, 0.1).unwrap();
    s.pump();
    assert!(s.eval::<f64>("clip.TimePosition") > 0.);
    super::super::step(&s.lua, &s.ctx, 0.2).unwrap();
    s.pump();
    assert_eq!(s.eval::<String>("table.concat(events, ',')"), "Played false,Ended");
    assert!(!s.eval::<bool>("clip.IsPlaying"));
}

#[test]
fn failed_loads_keep_playing_at_zero_and_log_like_the_client() {
    let s = setup(Vec::new());
    s.run(r#"
        local log = game:GetService("LogService")
        lines = {}
        log.MessageOut:Connect(function(text, kind) table.insert(lines, kind.Name .. " " .. text) end)
        bad = {}
        for i, uri in {"abc", "rbxassetid://+5", "rbxassetid://0", "rbxassetid://99", "rbxasset://sounds/switch_open.wav"} do
            local sound = Instance.new("Sound")
            sound.SoundId = uri
            sound.Parent = workspace
            bad[i] = sound
        end
        bad[4]:Play()
    "#);
    s.settle();
    s.frame();
    super::super::step(&s.lua, &s.ctx, 0.5).unwrap();
    s.pump();
    assert_eq!(
        s.eval::<String>(r#"local t = {} for _, v in bad do table.insert(t, tostring(v.IsLoaded)) end return table.concat(t, ",")"#),
        "false,false,false,false,false"
    );
    assert_eq!(s.eval::<String>("tostring(bad[4].IsPlaying) .. bad[4].TimePosition"), "true0");
    let lines: String = s.eval("table.concat(lines, '\\n')");
    assert_eq!(lines, [
        "MessageError Failed to load sound abc: Temp read failed.",
        "MessageError Failed to load sound rbxassetid://+5: Failed to construct AssetDelivery v3 batch request entry",
        "MessageError Failed to load sound rbxassetid://0: Request asset was not found",
        "MessageError Failed to load sound rbxasset://sounds/switch_open.wav: Temp read failed.",
    ].join("\n"));
    assert_eq!(
        s.eval::<String>(r#"local cp = game:GetService("ContentProvider")
            return cp:GetAssetFetchStatus("rbxassetid://99").Name .. cp:GetAssetFetchStatus("abc").Name"#),
        "FailureFailure"
    );
}

#[test]
fn bundled_sounds_load_with_the_client_files_lengths() {
    let s = setup(vec![
        sound("ouch", "ws", "rbxasset://sounds/ouch.ogg"),
        sound("jump", "rs", "rbxasset://Sounds//Action_Jump.mp3"),
    ]);
    s.until("workspace.Sound.IsLoaded and game.ReplicatedStorage.Sound.IsLoaded");
    assert_eq!(s.eval::<f64>("workspace.Sound.TimeLength"), 7327. / 22050.);
    assert_eq!(s.eval::<f64>("game.ReplicatedStorage.Sound.TimeLength"), 14976. / 44100.);
    assert_eq!(
        s.eval::<String>(r#"return game:GetService("ContentProvider"):GetAssetFetchStatus("rbxasset://sounds/ouch.ogg").Name"#),
        "Success"
    );
    assert_eq!(s.fetches.load(Ordering::SeqCst), 0);
}

#[test]
fn preloading_a_loose_sound_fetches_without_loading_it() {
    let s = setup(Vec::new());
    s.run(r#"
        loose = Instance.new("Sound")
        loose.SoundId = "rbxassetid://74"
        task.spawn(function()
            game:GetService("ContentProvider"):PreloadAsync({loose})
            done = game:GetService("ContentProvider"):GetAssetFetchStatus("rbxassetid://74").Name
        end)
    "#);
    s.until("done ~= nil");
    assert_eq!(s.eval::<String>("done .. tostring(loose.IsLoaded)"), "Successfalse");
    assert_eq!(s.fetches.load(Ordering::SeqCst), 1);
}

#[test]
fn soundid_forms_resolve_like_the_client() {
    let asset = |uri: &str| source(uri);
    for (uri, id) in [
        ("rbxassetid://12", 12),
        ("rbxassetid:// 12", 12),
        ("rbxassetid://012 ", 12),
        ("http://www.roblox.com/asset/?id=12", 12),
        ("https://www.roblox.com/asset?id=12", 12),
        ("http://www.roblox.com/asset/?ID=12", 12),
        ("https://www.roblox.com/Asset/?id=12&version=1", 12),
        ("http://roblox.com/asset/?id=12", 12),
        ("https://assetdelivery.roblox.com/v1/asset/?id=12", 12),
        ("rbxasset://sounds/button.WAV", 911771771),
        ("rbxasset://sounds/snap.mp3", 5941783247),
        ("rbxasset://music/ufofly.wav", 12221842),
    ] {
        assert_eq!(asset(uri), Source::Asset(id), "{uri}");
    }
    for (uri, reason) in [
        ("rbxassetid://+12", BAD_ENTRY),
        ("rbxassetid://12/", BAD_ENTRY),
        ("rbxassetid://12?x=1", BAD_ENTRY),
        ("rbxassetid://abc", BAD_ENTRY),
        ("rbxassetid://0", NOT_FOUND),
        ("RBXASSETID://12", TEMP_READ),
        (" rbxassetid://12", TEMP_READ),
        ("abc", TEMP_READ),
        ("rbxasset://sounds/bass_knock_simple.wav", TEMP_READ),
    ] {
        assert_eq!(asset(uri), Source::Fails(reason), "{uri}");
    }
    assert_eq!(asset("rbxasset://sounds/uuhhh.wav"), Source::Bundled(7327. / 22050.));
    assert_eq!(asset("rbxasset://sounds/action_falling.mp3"), Source::Bundled(10.));
    assert_eq!(asset("rbxasset://sounds/volume_slider.ogg"), Source::Bundled(40580. / 48000.));
    assert_eq!(asset("rbxasset://workspace/a.mp3"), Source::Workspace);
    assert!(LEGACY.windows(2).all(|w| w[0].0 < w[1].0), "LEGACY must stay sorted");
}

#[test]
fn kept_results_are_bounded() {
    let mut loads = Loads::default();
    for id in 0..MAX_RESULTS + 100 {
        loads.remember(fetch_key(id as u64 + 1), Some(1.));
    }
    assert_eq!(loads.results.len(), MAX_RESULTS);
    assert_eq!(loads.order.len(), MAX_RESULTS);
    assert!(!loads.results.contains_key("rbxassetid://1"));
}

/// Counts delivery batches: a place's Sounds are asked for together.
struct Batches(Arc<AtomicUsize>, Arc<AtomicUsize>);
impl AnimationBackend for Batches {
    fn load(&self, _: &str) -> Result<Json, AssetError> {
        Err(AssetError::LocalUnavailable)
    }
    fn content_bytes(&self, _: &str) -> Result<Vec<u8>, AssetError> {
        Ok(wav(0.25))
    }
    fn content_bytes_each(&self, references: &[String], each: &mut dyn FnMut(usize, Result<Vec<u8>, AssetError>)) {
        self.0.fetch_add(1, Ordering::SeqCst);
        self.1.fetch_max(references.len(), Ordering::SeqCst);
        for index in 0..references.len() {
            each(index, self.content_bytes(&references[index]));
        }
    }
}

#[test]
fn many_sounds_are_fetched_in_delivery_batches_once_per_asset() {
    let sounds = (0..240)
        .map(|i| sound(&format!("s{i:03}"), "ws", &format!("rbxassetid://{}", 5000 + i % 120)))
        .collect();
    let s = setup(sounds);
    let batches = Arc::new(AtomicUsize::new(0));
    let widest = Arc::new(AtomicUsize::new(0));
    s.lua.set_app_data(Arc::new(Batches(batches.clone(), widest.clone())) as Arc<dyn AnimationBackend>);
    s.settle();
    s.until(r#"local n = 0 for _, v in workspace:GetChildren() do if v:IsA("Sound") and v.IsLoaded then n += 1 end end return n == 240"#);
    assert_eq!(widest.load(Ordering::SeqCst), BATCH);
    assert_eq!(batches.load(Ordering::SeqCst), 3, "120 assets in batches of {BATCH}");
    // Lengths only: no samples are kept for Sounds that do not play.
    assert!(ensure_store(&s.lua).mixer.is_none());
}

impl Session {
    fn delta(&self, seq: u64, actions: Json) {
        world::apply_delta_with_lua(
            &self.lua,
            &self.ctx,
            &json!({"version":1,"delta":true,"sequence":seq,"actions":actions}),
            None,
        )
        .unwrap();
        self.pump();
    }
}

/// Live sessions get their Sounds by replication: a received Sound loads
/// unplayed, one that arrives before its parent loads once the parent does,
/// and a received SoundId or removal unloads, signalled before the change's
/// own events as for a script's write or Destroy.
#[test]
fn received_sounds_load_like_local_ones() {
    let s = setup(Vec::new());
    s.frame();
    s.delta(1, json!([
        {"sequence":1,"kind":"create","node":{"id":"owl","class_name":"Sound","name":"OwlSound","parent":"rs",
            "properties":{"SoundId":"rbxassetid://76"}}}
    ]));
    s.until("game.ReplicatedStorage.OwlSound.IsLoaded");
    assert_eq!(s.eval::<f64>("game.ReplicatedStorage.OwlSound.TimeLength"), 1.5);
    s.delta(2, json!([
        {"sequence":2,"kind":"create","node":{"id":"kid","class_name":"Sound","name":"Kid","parent":"box",
            "properties":{"SoundId":"rbxassetid://72"}}}
    ]));
    for _ in 0..5 {
        s.frame();
    }
    s.delta(3, json!([
        {"sequence":3,"kind":"create","node":{"id":"box","class_name":"Folder","name":"Box","parent":"ws","properties":{}}}
    ]));
    s.until("workspace:FindFirstChild('Box') ~= nil and workspace.Box.Kid.IsLoaded");
    s.run(r#"
        kid = workspace.Box.Kid
        owl = game.ReplicatedStorage.OwlSound
        order = {}
        kid.Changed:Connect(function(p) table.insert(order, p) end)
        owl.Changed:Connect(function(p) table.insert(order, "owl " .. p) end)
        function take() local text = table.concat(order, ",") table.clear(order) return text end
    "#);
    s.delta(4, json!([{"sequence":4,"kind":"set","id":"kid","property":"SoundId","value":"rbxassetid://74"}]));
    assert_eq!(s.eval::<String>("tostring(kid.IsLoaded) .. ' ' .. kid.TimeLength"), "false 0");
    s.frame();
    assert_eq!(s.eval::<String>("take()"), "IsLoaded,SoundId");
    s.until("kid.IsLoaded");
    assert_eq!(s.eval::<f64>("kid.TimeLength"), 1.0);
    s.frame();
    assert_eq!(s.eval::<String>("take()"), "IsLoaded,TimeLength");
    s.delta(5, json!([{"sequence":5,"kind":"destroy","id":"owl"}]));
    s.frame();
    assert_eq!(s.eval::<String>("tostring(owl.IsLoaded) .. ' ' .. owl.TimeLength"), "false 0");
    assert_eq!(s.eval::<String>("take()"), "owl IsLoaded,owl Parent");
    assert!(s.lua.app_data_ref::<Loads>().unwrap().book_ref(&s.ctx).unwrap().sounds.get("owl").is_none());
}

/// An MP3 asset: `frames` MPEG-1 Layer III frames at 44.1 kHz after an ID3 tag.
fn mp3(frames: usize) -> Vec<u8> {
    let mut bytes = b"ID3\x04\x00\x00\x00\x00\x00\x00".to_vec();
    for _ in 0..frames {
        bytes.extend([0xff, 0xfb, 0x90, 0x64]);
        bytes.extend(std::iter::repeat_n(0u8, 413));
    }
    bytes
}

struct Mp3s;
impl AnimationBackend for Mp3s {
    fn load(&self, _: &str) -> Result<Json, AssetError> {
        Err(AssetError::LocalUnavailable)
    }
    fn content_bytes(&self, _: &str) -> Result<Vec<u8>, AssetError> {
        Ok(mp3(1859))
    }
}

/// Roblox's client gives an MP3 every frame it holds (Info frame included,
/// no gapless trim): a 1859-frame music asset reads 48.56163265 on 0.751.
#[test]
fn mp3_assets_read_the_client_length() {
    let s = setup(vec![sound("music", "ss", "rbxassetid://9043359885")]);
    s.lua.set_app_data(Arc::new(Mp3s) as Arc<dyn AnimationBackend>);
    s.until("game:GetService('SoundService').Sound.IsLoaded");
    assert_eq!(s.eval::<String>("string.format('%.10g', game:GetService('SoundService').Sound.TimeLength)"), "48.56163265");
}

/// Jailbreak's Std.Audio plays a Sound on an effect part and waits
/// `if not s.IsLoaded then s.Loaded:Wait() end` in a thread that holds it.
/// A Sound that leaves the DataModel before it loads never loads and never
/// fires Loaded or Ended, here as on the real 0.751 client (probe t5snd in
/// Jailbreak, 29 Dec 2026, tests/fixtures/real-client/sound-waiters): its
/// waiter is collected when the Sound or its part is destroyed (D, S: 0 of
/// 200 left after full collections) and kept while the part is only
/// unparented (U: 200 of 200), as for any `:Wait()` on a live orphan.
#[test]
fn waiters_on_sounds_that_never_load_go_with_them_like_the_client() {
    let s = setup(Vec::new());
    s.run(r#"
        weak = setmetatable({}, {__mode = "v"})
        local function waiter(sound)
            return task.spawn(function()
                local keep = sound
                if not keep.IsLoaded then keep.Loaded:Wait() end
                keep.Name = "loaded"
            end)
        end
        for i = 1, 200 do
            local p = Instance.new("Part")
            local d = Instance.new("Sound")
            d.SoundId = "rbxassetid://71"
            d.Parent = p
            d:Play()
            weak["D" .. i] = waiter(d)
            weak["Ds" .. i] = d
            p:Destroy()
            local p2 = Instance.new("Part")
            local u = Instance.new("Sound")
            u.SoundId = "rbxassetid://71"
            u.Parent = p2
            u:Play()
            weak["U" .. i] = waiter(u)
            weak["Us" .. i] = u
            local d2 = Instance.new("Sound")
            d2.SoundId = "rbxassetid://71"
            weak["S" .. i] = waiter(d2)
            weak["Ss" .. i] = d2
            d2:Destroy()
        end
        -- One that loads in the DataModel goes on and finishes.
        live = Instance.new("Sound")
        live.SoundId = "rbxassetid://71"
        live.Parent = workspace
        weak.L = waiter(live)
        function count(prefix)
            local n = 0
            for i = 1, 200 do if weak[prefix .. i] ~= nil then n += 1 end end
            return n
        end
    "#);
    s.until("live.Name == 'loaded'");
    for _ in 0..3 {
        s.frame();
    }
    s.lua.gc_collect().unwrap();
    s.lua.gc_collect().unwrap();
    assert_eq!(
        s.eval::<String>(r#"return string.format("D=%d Ds=%d U=%d Us=%d S=%d Ss=%d", count("D"), count("Ds"), count("U"), count("Us"), count("S"), count("Ss"))"#),
        "D=0 Ds=0 U=200 Us=200 S=0 Ss=0"
    );
    assert_eq!(
        s.eval::<String>(r#"local u = weak.Us1 return tostring(u.IsLoaded) .. tostring(u.IsPlaying) .. u.TimeLength .. coroutine.status(weak.U1)"#),
        "falsetrue0suspended"
    );
    assert!(s.eval::<bool>("weak.L == nil or coroutine.status(weak.L) == 'dead'"));
}
