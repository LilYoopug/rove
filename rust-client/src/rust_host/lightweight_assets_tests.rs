//! Lightweight mode drops received visual and audio asset properties (Texture,
//! Image, MeshId, SoundId...) to save memory. A real client never fails a read
//! of a property its instance has, so a game script reading one Rove dropped
//! gets what it would for a property the server left out, never an error.
//! Bee Swarm Simulator's BeeTypes reads `Thumbnails:FindFirstChild(name).Texture`
//! and `BeeModels[name]:Clone().FaceTexture.Texture` while it loads; the error
//! stopped it and the ~25 modules that require it.
use super::world::{World, WorldRef};
use mlua::Lua;
use serde_json::{json, Value as Json};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

fn received(lightweight: bool) -> Json {
    let node = |id: &str, class: &str, parent: &str, properties: Json| json!({"id":id,"class_name":class,
        "name":id,"parent":parent,"properties":properties,"server_owned":true,"received_creation_complete":true});
    let part = json!({"CFrame":{"$cframe":{"position":[0,5,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
        "Size":{"$vector3":[2,2,2]}});
    let mut snapshot = json!({"version":1,"sequence":3,"services":{"Workspace":"ws","ReplicatedStorage":"rs"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        node("ws", "Workspace", "game", json!({})),
        node("rs", "ReplicatedStorage", "game", json!({})),
        node("Thumbnails", "Folder", "rs", json!({})),
        // What a lightweight session holds of a received decal: no Texture.
        node("Basic Bee", "Decal", "Thumbnails", json!({})),
        // A value the world does hold is answered as it is.
        node("Kept", "Decal", "Thumbnails", json!({"Texture":"rbxassetid://5"})),
        node("BeeModels", "Folder", "rs", json!({})),
        node("BasicModel", "Model", "BeeModels", json!({})),
        node("FaceTexture", "Decal", "BasicModel", json!({})),
        node("Body", "MeshPart", "BasicModel", part.clone()),
        node("Head", "Part", "BasicModel", part.clone()),
        node("Mesh", "SpecialMesh", "Head", json!({})),
        node("Look", "SurfaceAppearance", "Body", json!({})),
        node("Buzz", "Sound", "BasicModel", json!({})),
        node("Sparkles", "ParticleEmitter", "Head", json!({})),
        node("Gui", "ScreenGui", "rs", json!({})),
        node("Icon", "ImageLabel", "Gui", json!({})),
        node("Clip", "VideoFrame", "Gui", json!({})),
        node("Plain", "Part", "ws", part),
        // A record still arriving.
        {"id":"Arriving","class_name":"Decal","name":"Arriving","parent":"Thumbnails","properties":{},"server_owned":true},
    ]});
    if lightweight {
        snapshot["lightweight_assets"] = json!(true);
    }
    snapshot
}

/// The snapshot as a world that holds its nodes and as one that reads them
/// through the shared received view (the live session's).
fn worlds(snapshot: &Json) -> Vec<WorldRef> {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let schema = Schema {
        version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![], events: vec![],
        strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0,
    };
    let projection = ProjectionContext::new(&schema, HashMap::new()).unwrap();
    let store = WorldStore::from_snapshot(snapshot).unwrap();
    let view = SharedWorldView::projected(store.view(), projection);
    [false, true]
        .into_iter()
        .map(|shared| Rc::new(RefCell::new(World::from_snapshot(snapshot, shared.then_some(&view)).unwrap())))
        .collect()
}

const PROBE: &str = r#"
    local rs = game:GetService("ReplicatedStorage")
    local thumbs = rs.Thumbnails
    local model = rs.BeeModels.BasicModel
    e("thumbnail", function() return thumbs:FindFirstChild("Basic Bee").Texture end)
    e("thumbnail content", function() return thumbs["Basic Bee"].TextureContent.SourceType end)
    e("arriving", function() return thumbs.Arriving.Texture end)
    e("kept", function() return thumbs.Kept.Texture end)
    e("kept clone", function() return thumbs.Kept:Clone().Texture end)
    e("face", function() return model.FaceTexture.Texture end)
    e("face of clone", function() return model:Clone().FaceTexture.Texture end)
    e("mesh id", function() return model.Body.MeshId end)
    e("mesh content", function() return model.Body.MeshContent.SourceType end)
    e("mesh texture", function() return model.Body.TextureID end)
    e("special mesh", function() return model.Head.Mesh.MeshId end)
    e("special texture", function() return model.Head.Mesh.TextureId end)
    e("color map", function() return model.Body.Look.ColorMapContent.SourceType end)
    e("sound id", function() return model.Buzz.SoundId end)
    e("audio content", function() return model.Buzz.AudioContent.SourceType end)
    e("particles", function() return model.Head.Sparkles.Texture end)
    e("image", function() return rs.Gui.Icon.Image end)
    e("image content", function() return rs.Gui.Icon.ImageContent.SourceType end)
    e("video", function() return rs.Gui.Clip.Video end)
    e("set", function()
        local decal = thumbs["Basic Bee"]
        decal.Texture = "rbxassetid://7"
        return decal.Texture .. " " .. decal.TextureContent.Uri .. " " .. decal:Clone().Texture
    end)
    e("made", function()
        local decal = Instance.new("Decal")
        decal.Texture = "rbxassetid://9"
        return decal:Clone().Texture
    end)
    -- A Part has no Texture: that read is no more an answer here than without the mode.
    e("plain", function() return workspace.Plain.Texture end)
"#;

/// Runs `PROBE` as a scheduled game-script thread (identity 2) and returns
/// "key=OK:<type>:<value>" / "key=E:<message>" lines.
fn probe(world: &WorldRef) -> String {
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, world).unwrap();
    let source = format!(
        r#"
        setthreadidentity(2)
        local out = {{}}
        function e(k, f)
            local ok, v = pcall(f)
            table.insert(out, k .. "=" .. (ok and ("OK:" .. typeof(v) .. ":" .. tostring(v)) or ("E:" .. tostring(v))))
        end
        {PROBE}
        REPORT = table.concat(out, "\n")
        "#
    );
    let f = lua.load(&source).into_function().unwrap();
    super::scheduler::enqueue(&lua, f, mlua::MultiValue::new()).unwrap();
    // A debug build on a loaded machine can outlast a step's budget, and the
    // scheduler then resumes the thread on the next step: step until it is done.
    for _ in 0..50 {
        let step = super::scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_millis(60));
        assert!(step.errors.is_empty(), "{:?}", step.errors);
        if lua.globals().contains_key("REPORT").unwrap() {
            break;
        }
    }
    lua.globals().get("REPORT").expect("the probe finished")
}

#[test]
fn lightweight_asset_reads_answer_like_an_omitted_property() {
    let full = worlds(&received(false)).iter().map(probe).collect::<Vec<_>>();
    for (at, world) in worlds(&received(true)).iter().enumerate() {
        let report = probe(world);
        let get = |key: &str| {
            report
                .lines()
                .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
                .unwrap_or_else(|| panic!("no {key} in {report}"))
                .to_owned()
        };
        for (key, want) in [
            ("thumbnail", "OK:string:"),
            ("thumbnail content", "OK:EnumItem:Enum.ContentSourceType.None"),
            ("arriving", "OK:string:"),
            ("kept", "OK:string:rbxassetid://5"),
            ("kept clone", "OK:string:rbxassetid://5"),
            ("face", "OK:string:"),
            ("face of clone", "OK:string:"),
            ("mesh id", "OK:string:"),
            ("mesh content", "OK:EnumItem:Enum.ContentSourceType.None"),
            ("mesh texture", "OK:string:"),
            ("special mesh", "OK:string:"),
            ("special texture", "OK:string:"),
            ("color map", "OK:EnumItem:Enum.ContentSourceType.None"),
            ("sound id", "OK:string:"),
            ("audio content", "OK:EnumItem:Enum.ContentSourceType.None"),
            ("image", "OK:string:"),
            ("image content", "OK:EnumItem:Enum.ContentSourceType.None"),
            ("video", "OK:string:"),
            ("set", "OK:string:rbxassetid://7 rbxassetid://7 rbxassetid://7"),
            ("made", "OK:string:rbxassetid://9"),
        ] {
            assert_eq!(get(key), want, "{key} (world {at}):\n{report}");
        }
        // The class default, as for an emitter the server sent without a texture.
        assert_eq!(get("particles"), "OK:string:rbxasset://textures/particles/sparkles_main.dds", "{report}");
        // Roblox's answer for a name the class does not have.
        assert_eq!(get("plain"), r#"E:Texture is not a valid member of Part "ws.Plain""#, "{report}");
        assert!(!report.contains("lightweight asset mode"), "{report}");
        // Dropping a value reads as a server that never sent it: the same answers.
        assert_eq!(report, full[at], "lightweight and full worlds differ (world {at})");
    }
}
