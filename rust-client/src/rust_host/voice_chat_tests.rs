use crate::rust_host::client_data::{set_award_reader, BadgeAwardReader};
use crate::rust_host::editable_tests::setup;
use crate::rust_host::{scheduler, world};
use mlua::{Lua, Result};
use serde_json::{json, Value as Json};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The session's voice.roblox.com: records each path and answers `settings`.
struct Voice {
    paths: Mutex<Vec<String>>,
    settings: Json,
}

impl BadgeAwardReader for Voice {
    fn read(&self, _: i64, _: &[i64]) -> std::result::Result<Json, ()> {
        Err(())
    }
    fn voice_get(&self, path: &str) -> std::result::Result<Json, ()> {
        self.paths.lock().unwrap().push(path.to_owned());
        if path == "/v1/settings" {
            return Ok(self.settings.clone());
        }
        Ok(json!({"showAgeVerificationOverlay": false}))
    }
}

impl Voice {
    fn new(settings: Json) -> Arc<Self> {
        Arc::new(Self { paths: Mutex::new(Vec::new()), settings })
    }
    fn paths(&self) -> Vec<String> {
        self.paths.lock().unwrap().clone()
    }
}

/// The live answer for a pool account that cannot use voice (28 Dec 2026).
fn not_eligible() -> Json {
    json!({"isVoiceEnabled":false,"isUserOptIn":false,"isUserEligible":false,"isBanned":false,"banReason":0,
        "bannedUntil":null,"canVerifyAgeForVoice":true,"isVerifiedForVoice":false,"denialReason":3})
}

fn session() -> Result<(Lua, world::WorldRef, scheduler::SchedulerRef)> {
    let (lua, ctx) = setup()?;
    world::set_engine_property(&ctx, "player", "UserId", json!(19), None)?;
    // Joined: the camera is the one the client keeps (`camera::settled_camera`).
    ctx.borrow_mut().snapshot["initial_replication_complete"] = json!(true);
    let s = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &s)?;
    Ok((lua, ctx, s))
}

fn run_until(lua: &Lua, s: &scheduler::SchedulerRef, flag: &str) -> Result<()> {
    let started = Instant::now();
    while !lua.globals().get::<bool>(flag)? {
        assert!(started.elapsed() < Duration::from_secs(60), "{flag} was never set");
        let report = scheduler::step(lua, s, Instant::now(), Duration::from_millis(60));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

#[test]
fn eligibility_checks_match_the_real_client_before_any_request() -> Result<()> {
    let (lua, _ctx, s) = session()?;
    let voice = Voice::new(not_eligible());
    set_award_reader(&lua, Some(voice.clone()));
    // Each case as the real 0.751 client answered it on 28 Dec 2026 (pcall's results).
    lua.load(r#"
        local v = game:GetService("VoiceChatService")
        local function call(...) return table.pack(pcall(v.IsVoiceEnabledForUserIdAsync, v, ...)) end
        task.spawn(function()
            other = call(1)
            negative = call(-1)
            zero = call(0)
            none = call(nil)
            missing = call()
            word = call("abc")
            dotted = table.pack(pcall(function() return v.IsVoiceEnabledForUserIdAsync(nil, 19) end))
            done = true
        end)
    "#).exec()?;
    run_until(&lua, &s, "done")?;
    lua.load(r#"
        local other_msg = "VoiceChatService:IsVoiceEnabledForUserIdAsync() cannot access eligibility info for other users"
        assert(other[1] == false and tostring(other[2]):find(other_msg, 1, true), tostring(other[2]))
        assert(negative[1] == true and negative[2] == false and negative.n == 2)
        assert(zero[1] == true and zero[2] == false)
        assert(none[1] == false and tostring(none[2]):find("Argument 1 missing or nil", 1, true), tostring(none[2]))
        assert(missing[1] == false and tostring(missing[2]):find("Argument 1 missing or nil", 1, true))
        assert(word[1] == false and tostring(word[2]):find("Unable to cast string to User", 1, true), tostring(word[2]))
        assert(dotted[1] == false and tostring(dotted[2]):find("Expected ':' not '.'", 1, true), tostring(dotted[2]))
    "#).exec()?;
    assert!(voice.paths().is_empty(), "nothing is asked for these: {:?}", voice.paths());
    Ok(())
}

#[test]
fn the_local_players_answer_yields_once_then_comes_from_the_cache() -> Result<()> {
    let (lua, _ctx, s) = session()?;
    let voice = Voice::new(not_eligible());
    set_award_reader(&lua, Some(voice.clone()));
    lua.load(r#"
        local v = game:GetService("VoiceChatService")
        frame = 0
        game:GetService("RunService").Heartbeat:Connect(function() frame += 1 end)
        task.spawn(function()
            local before = frame
            first = v:IsVoiceEnabledForUserIdAsync(19)
            first_yielded = coroutine.running() ~= nil
            local t = os.clock()
            second = v:IsVoiceEnabledForUserIdAsync("19")
            third = v:IsVoiceEnabledForUserIdAsync(19.5)
            other_after = table.pack(pcall(v.IsVoiceEnabledForUserIdAsync, v, 20))
            done = true
        end)
        started_synchronously = done == true
    "#).exec()?;
    assert!(!lua.globals().get::<bool>("started_synchronously")?, "the first call yields");
    run_until(&lua, &s, "done")?;
    lua.load(r#"
        assert(first == false and second == false and third == false)
        assert(other_after[1] == false and tostring(other_after[2]):find("cannot access eligibility info for other users", 1, true))
    "#).exec()?;
    assert_eq!(voice.paths(), vec!["/v1/settings".to_string()], "one request, then the cached answer");
    Ok(())
}

#[test]
fn an_eligible_account_reads_true_and_a_bad_reply_errors_like_the_client() -> Result<()> {
    let (lua, _ctx, s) = session()?;
    set_award_reader(&lua, Some(Voice::new(json!({"isVoiceEnabled": true, "isUserEligible": true}))));
    lua.load(r#"
        task.spawn(function() yes = game:GetService("VoiceChatService"):IsVoiceEnabledForUserIdAsync(19); done = true end)
    "#).exec()?;
    run_until(&lua, &s, "done")?;
    assert!(lua.globals().get::<bool>("yes")?);

    let (lua, _ctx, s) = session()?;
    set_award_reader(&lua, Some(Voice::new(json!({"errors": [{"code": 0, "message": ""}]}))));
    lua.load(r#"
        task.spawn(function()
            bad = table.pack(pcall(function() return game:GetService("VoiceChatService"):IsVoiceEnabledForUserIdAsync(19) end))
            done = true
        end)
    "#).exec()?;
    run_until(&lua, &s, "done")?;
    lua.load(r#"
        assert(bad[1] == false)
        assert(tostring(bad[2]):find("VoiceChatExtension:IsVoiceEnabledForUserIdAsync() voice settings returned invalid response.", 1, true), tostring(bad[2]))
    "#).exec()?;
    Ok(())
}

#[test]
fn without_a_local_player_the_client_says_edit_mode_and_offline_answers_false() -> Result<()> {
    let (lua, ctx, s) = session()?;
    ctx.borrow_mut().snapshot["local_player"] = Json::Null;
    lua.load(r#"
        task.spawn(function()
            early = table.pack(pcall(function() return game:GetService("VoiceChatService"):IsVoiceEnabledForUserIdAsync(19) end))
            done = true
        end)
    "#).exec()?;
    run_until(&lua, &s, "done")?;
    lua.load(r#"
        assert(early[1] == false)
        assert(tostring(early[2]):find("VoiceChatService:IsVoiceEnabledForUserIdAsync() is not available in edit mode", 1, true), tostring(early[2]))
    "#).exec()?;

    // No session account (a snapshot run): nothing to ask, so not voice enabled.
    let (lua, _ctx, s) = session()?;
    lua.load(r#"
        task.spawn(function() offline = game:GetService("VoiceChatService"):IsVoiceEnabledForUserIdAsync(19); done = true end)
    "#).exec()?;
    run_until(&lua, &s, "done")?;
    assert!(!lua.globals().get::<bool>("offline")?);
    Ok(())
}

#[test]
fn joining_sends_the_clients_voice_reads_and_primes_the_answer() -> Result<()> {
    let (lua, ctx, s) = session()?;
    world::set_engine_property(&ctx, "game", "PlaceId", json!(1818), None)?;
    world::set_engine_property(&ctx, "game", "GameId", json!(13058), None)?;
    let voice = Voice::new(not_eligible());
    set_award_reader(&lua, Some(voice.clone()));
    let started = Instant::now();
    while voice.paths().iter().filter(|p| *p == "/v1/settings").count() < 2 {
        assert!(started.elapsed() < Duration::from_secs(20), "join reads: {:?}", voice.paths());
        super::step(&lua, &ctx)?;
        std::thread::sleep(Duration::from_millis(5));
    }
    // Later frames take in the answer and never send the reads again.
    for _ in 0..20 {
        super::step(&lua, &ctx)?;
        std::thread::sleep(Duration::from_millis(5));
    }
    let paths = voice.paths();
    assert_eq!(paths.len(), 3, "{paths:?}");
    assert_eq!(paths[0], "//v1/settings/verify/show-age-verification-overlay/13058?placeId=1818");
    assert!(paths[1..].iter().all(|p| p == "/v1/settings"));
    lua.load(r#"
        task.spawn(function()
            local t = os.clock()
            cached = game:GetService("VoiceChatService"):IsVoiceEnabledForUserIdAsync(19)
            done = true
        end)
        answered_at_once = done == true
    "#).exec()?;
    assert!(lua.globals().get::<bool>("answered_at_once")?, "the join read's answer is the cached one");
    run_until(&lua, &s, "done")?;
    assert!(!lua.globals().get::<bool>("cached")?);
    assert_eq!(voice.paths().len(), 3, "no request after the join reads");
    Ok(())
}

#[test]
fn only_the_two_join_paths_may_be_read() {
    assert!(super::allowed_path("/v1/settings"));
    assert!(super::allowed_path("//v1/settings/verify/show-age-verification-overlay/13058?placeId=1818"));
    for bad in ["/v1/settings/user-opt-in", "/v1/settings/universe/1", "//v1/settings/verify/show-age-verification-overlay/1?placeId=",
        "//v1/settings/verify/show-age-verification-overlay/1?placeId=2&x=3", "/v1/user-voice-connection-state"] {
        assert!(!super::allowed_path(bad), "{bad}");
    }
}

/// The listener objects under the camera and SoundService, as one line each:
/// class, parent class, and for a Wire its two ends' classes.
fn listener_tree(lua: &Lua) -> Result<String> {
    lua.load(r#"
        local rows = {}
        local function scan(root)
            for _, x in root:GetDescendants() do
                if x:IsA("AudioListener") or x:IsA("AudioDeviceOutput") or x:IsA("Wire") or (x:IsA("Attachment") and x:FindFirstChildOfClass("AudioListener")) then
                    local row = x.ClassName .. "<" .. x.Parent.ClassName
                    if x:IsA("Wire") then
                        row ..= " " .. (x.SourceInstance and x.SourceInstance.ClassName or "nil") .. "->" .. (x.TargetInstance and x.TargetInstance.ClassName or "nil")
                    end
                    table.insert(rows, row)
                end
            end
        end
        if workspace.CurrentCamera then scan(workspace.CurrentCamera) end
        scan(game:GetService("SoundService"))
        local character = game.Players.LocalPlayer.Character
        if character then scan(character) end
        table.sort(rows)
        return table.concat(rows, ";")
    "#).eval()
}

fn listener_world(setup_lua: &str) -> Result<(Lua, world::WorldRef)> {
    let (lua, ctx, s) = session()?;
    lua.load(setup_lua).exec()?;
    super::step(&lua, &ctx)?;
    lua.set_app_data(s);
    Ok((lua, ctx))
}

/// Runs what property changes queued (their handlers are deferred).
fn settle(lua: &Lua) {
    let s = lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
    for _ in 0..3 {
        let report = scheduler::step(lua, &s, Instant::now(), Duration::from_millis(60));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
}

#[test]
fn default_listener_follows_the_three_properties_like_the_corescript() -> Result<()> {
    // A place on the audio API with default voice: listener under the camera, its Wire
    // inside it and the output inside the Wire.
    let (lua, _) = listener_world(r#"
        if not workspace.CurrentCamera then workspace.CurrentCamera = Instance.new("Camera", workspace) end
        game:GetService("VoiceChatService").UseAudioApi = Enum.AudioApiRollout.Enabled
    "#)?;
    assert_eq!(listener_tree(&lua)?, "AudioDeviceOutput<Wire;AudioListener<Camera;Wire<AudioListener AudioListener->AudioDeviceOutput");
    lua.load(r#"
        local l = workspace.CurrentCamera:FindFirstChildOfClass("AudioListener")
        assert(l.Name == "AudioListener" and l.Wire.Name == "Wire" and l.Wire.AudioDeviceOutput.Name == "AudioDeviceOutput")
    "#).exec()?;

    // The default (Automatic) audio API, as Crossroads has it on a real client: nothing.
    let (lua, ctx) = listener_world(r#"
        if not workspace.CurrentCamera then workspace.CurrentCamera = Instance.new("Camera", workspace) end
    "#)?;
    assert_eq!(listener_tree(&lua)?, "");
    // Turning the API on later makes it then, once.
    lua.load(r#"game:GetService("VoiceChatService").UseAudioApi = Enum.AudioApiRollout.Enabled"#).exec()?;
    settle(&lua);
    super::step(&lua, &ctx)?;
    lua.load(r#"local v = game:GetService("VoiceChatService"); v.EnableDefaultVoice = false; v.EnableDefaultVoice = true"#).exec()?;
    settle(&lua);
    assert_eq!(listener_tree(&lua)?, "AudioDeviceOutput<Wire;AudioListener<Camera;Wire<AudioListener AudioListener->AudioDeviceOutput");

    // EnableDefaultVoice off keeps it away; None never makes one.
    let (lua, _) = listener_world(r#"
        if not workspace.CurrentCamera then workspace.CurrentCamera = Instance.new("Camera", workspace) end
        local v = game:GetService("VoiceChatService")
        v.UseAudioApi = Enum.AudioApiRollout.Enabled
        v.EnableDefaultVoice = false
    "#)?;
    assert_eq!(listener_tree(&lua)?, "");
    let (lua, _) = listener_world(r#"
        if not workspace.CurrentCamera then workspace.CurrentCamera = Instance.new("Camera", workspace) end
        game:GetService("VoiceChatService").UseAudioApi = Enum.AudioApiRollout.Enabled
        game:GetService("SoundService").DefaultListenerLocation = Enum.ListenerLocation.None
    "#)?;
    assert_eq!(listener_tree(&lua)?, "");
    Ok(())
}

#[test]
fn camera_and_character_listeners_use_the_main_output() -> Result<()> {
    // Camera: listener under the camera wired to an AudioDeviceOutput in SoundService
    // (one the game already has there, else a new one).
    let (lua, _) = listener_world(r#"
        if not workspace.CurrentCamera then workspace.CurrentCamera = Instance.new("Camera", workspace) end
        game:GetService("SoundService").DefaultListenerLocation = Enum.ListenerLocation.Camera
    "#)?;
    assert_eq!(listener_tree(&lua)?, "AudioDeviceOutput<SoundService;AudioListener<Camera;Wire<AudioListener AudioListener->AudioDeviceOutput");
    let (lua, _) = listener_world(r#"
        if not workspace.CurrentCamera then workspace.CurrentCamera = Instance.new("Camera", workspace) end
        local ss = game:GetService("SoundService")
        local folder = Instance.new("Folder", ss)
        mine = Instance.new("AudioDeviceOutput", folder)
        ss.DefaultListenerLocation = Enum.ListenerLocation.Camera
    "#)?;
    lua.load(r#"
        local w = workspace.CurrentCamera:FindFirstChildOfClass("AudioListener"):FindFirstChildOfClass("Wire")
        assert(w.TargetInstance == mine, "the game's own output is the main one")
        assert(#game:GetService("SoundService"):GetDescendants() == 2)
    "#).exec()?;

    // Character: an Attachment on the PrimaryPart holds the listener, for each character.
    let (lua, _) = listener_world(r#"
        if not workspace.CurrentCamera then workspace.CurrentCamera = Instance.new("Camera", workspace) end
        local model = Instance.new("Model")
        local root = Instance.new("Part", model)
        root.Name = "HumanoidRootPart"
        model.PrimaryPart = root
        model.Parent = workspace
        game.Players.LocalPlayer.Character = model
        game:GetService("SoundService").DefaultListenerLocation = Enum.ListenerLocation.Character
    "#)?;
    assert_eq!(listener_tree(&lua)?, "Attachment<Part;AudioDeviceOutput<SoundService;AudioListener<Attachment;Wire<AudioListener AudioListener->AudioDeviceOutput");
    Ok(())
}

#[test]
fn the_listener_waits_for_the_camera_the_client_keeps() -> Result<()> {
    let (lua, ctx) = listener_world(r#"
        game:GetService("VoiceChatService").UseAudioApi = Enum.AudioApiRollout.Enabled
        workspace.CurrentCamera = nil
    "#)?;
    assert_eq!(listener_tree(&lua)?, "");
    lua.load(r#"workspace.CurrentCamera = Instance.new("Camera", workspace)"#).exec()?;
    super::step(&lua, &ctx)?;
    assert_eq!(listener_tree(&lua)?, "AudioDeviceOutput<Wire;AudioListener<Camera;Wire<AudioListener AudioListener->AudioDeviceOutput");
    Ok(())
}
