//! A translator decodes a LocalizationTable's Contents once per text, not on
//! every FormatByKey, Translate or GetString (Jailbreak formats hundreds of
//! strings from a large table during its startup run). These pin that a read
//! always answers from the table's current Contents.
use super::world::{self, World, WorldRef};
use mlua::Lua;
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

const CONTENTS: &str = r#"[{"key":"Play","source":"Play","values":{"fr-fr":"Jouer"}},{"key":"Stop","source":"Stop","context":"Menu","values":{"fr-fr":"Arreter"}}]"#;

fn decodes() -> usize {
    super::services::CONTENTS_DECODES.with(|count| count.get())
}

fn runtime() -> (Lua, WorldRef) {
    let snapshot = json!({"version":1,"sequence":3,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"lt","class_name":"LocalizationTable","name":"Strings","parent":"ws",
            "properties":{"Contents":CONTENTS,"SourceLocaleId":"en-us"},"server_owned":true},
        {"id":"lt2","class_name":"LocalizationTable","name":"Copy","parent":"ws",
            "properties":{"Contents":CONTENTS,"SourceLocaleId":"en-us"},"server_owned":true}
    ]});
    let world: WorldRef = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    crate::rust_host::install_bindings(&lua, &world).unwrap();
    (lua, world)
}

#[test]
fn received_contents_are_decoded_once_per_text() {
    let (lua, world) = runtime();
    let before = decodes();
    lua.load(r#"
        tr = workspace.Strings:GetTranslator("fr-fr")
        copy = workspace.Copy:GetTranslator("fr-fr")
        for i = 1, 50 do
            assert(tr:FormatByKey("Play") == "Jouer")
            assert(tr:Translate(workspace, "Play") == "Jouer")
            assert(workspace.Strings:GetString("fr-fr", "Stop") == "Arreter")
            assert(copy:FormatByKey("Stop") == "Arreter")
        end
        assert(not pcall(tr.FormatByKey, tr, "Missing"))
    "#).exec().unwrap();
    assert_eq!(decodes() - before, 1);

    // A received edit of one table is read at once; the other keeps its text.
    world::apply_delta_with_lua(&lua, &world, &json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"kind":"set","sequence":4,"id":"lt","property":"Contents",
            "value":r#"[{"key":"Play","source":"Play","values":{"fr-fr":"Rejouer"}}]"#}
    ]}), None).unwrap();
    lua.load(r#"
        assert(tr:FormatByKey("Play") == "Rejouer")
        assert(not pcall(tr.FormatByKey, tr, "Stop"))
        assert(copy:FormatByKey("Play") == "Jouer")
        assert(workspace.Copy:GetString("fr-fr", "Stop") == "Arreter")
    "#).exec().unwrap();
    assert_eq!(decodes() - before, 2);

    // Back to the first text: still known.
    world::apply_delta_with_lua(&lua, &world, &json!({"version":1,"delta":true,"sequence":5,"actions":[
        {"kind":"set","sequence":5,"id":"lt","property":"Contents","value":CONTENTS}
    ]}), None).unwrap();
    lua.load(r#"assert(tr:FormatByKey("Stop") == "Arreter")"#).exec().unwrap();
    assert_eq!(decodes() - before, 2);
}

#[test]
fn script_entries_and_invalid_contents_answer_as_before() {
    let (lua, world) = runtime();
    lua.load(r#"
        local t = workspace.Strings
        local tr = t:GetTranslator("fr-fr")
        assert(tr:FormatByKey("Play") == "Jouer")
        -- Entries a script sets come before the received Contents.
        t:SetEntryValue("Play", "Play", "", "fr-fr", "Encore")
        assert(tr:FormatByKey("Play") == "Encore")
        local rows = t:GetEntries()
        rows[1].Values["fr-fr"] = "Changed"
        assert(tr:FormatByKey("Play") == "Encore", "a copy, not the shared rows")
        assert(workspace.Copy:GetEntries()[1].Values["fr-fr"] == "Jouer")
    "#).exec().unwrap();
    world::apply_delta_with_lua(&lua, &world, &json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"kind":"set","sequence":4,"id":"lt2","property":"Contents","value":"{not json"}
    ]}), None).unwrap();
    lua.load(r#"
        local tr = workspace.Copy:GetTranslator("fr-fr")
        assert(not pcall(tr.FormatByKey, tr, "Play"))
        assert(#workspace.Copy:GetEntries() == 0)
    "#).exec().unwrap();
}

fn text_reads() -> usize {
    super::services::CONTENTS_TEXT_READS.with(|count| count.get())
}

#[test]
fn contents_are_read_again_only_after_a_write_to_the_table() {
    let (lua, world) = runtime();
    lua.load(r#"tr = workspace.Strings:GetTranslator("fr-fr")"#).exec().unwrap();
    let format = |key: &str| lua.load(format!("return tr:FormatByKey('{key}')")).eval::<String>().unwrap();
    let before = text_reads();
    for _ in 0..20 {
        assert_eq!(format("Play"), "Jouer");
    }
    assert_eq!(text_reads() - before, 1);

    // Writes elsewhere, local and received, leave the read standing.
    lua.load(r#"local f = Instance.new("Folder") f.Name = "Noise" f.Parent = workspace workspace.Copy.Name = "Copy2""#)
        .exec().unwrap();
    world::apply_delta_with_lua(&lua, &world, &json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"kind":"set","sequence":4,"id":"lt2","property":"SourceLocaleId","value":"fr-fr"}
    ]}), None).unwrap();
    assert_eq!(format("Stop"), "Arreter");
    assert_eq!(text_reads() - before, 1);

    // Any write to the table itself reads it again.
    world::apply_delta_with_lua(&lua, &world, &json!({"version":1,"delta":true,"sequence":5,"actions":[
        {"kind":"set","sequence":5,"id":"lt","property":"Contents",
            "value":r#"[{"key":"Play","source":"Play","values":{"fr-fr":"Encore"}}]"#}
    ]}), None).unwrap();
    assert_eq!(format("Play"), "Encore");
    assert_eq!(text_reads() - before, 2);
    lua.load(r#"workspace.Strings.Name = "Renamed""#).exec().unwrap();
    assert_eq!(format("Play"), "Encore");
    assert_eq!(text_reads() - before, 3);
    assert_eq!(format("Play"), "Encore");
    assert_eq!(text_reads() - before, 3);
}

#[test]
fn a_check_of_an_unchanged_table_walks_only_recent_writes() {
    let (lua, world) = runtime();
    lua.load(r#"
        tr = workspace.Strings:GetTranslator("fr-fr")
        a = Instance.new("Folder") a.Parent = workspace
        b = Instance.new("Folder") b.Parent = workspace
        function noise(n) for i = 1, n do a.Name = "A" .. i b.Name = "B" .. i end end
    "#).exec().unwrap();
    let format = |key: &str| lua.load(format!("return tr:FormatByKey('{key}')")).eval::<String>().unwrap();
    let walks = || super::services::CONTENTS_CHECK_WALKS.with(|most| most.replace(0));
    assert_eq!(format("Play"), "Jouer");
    let before = text_reads();
    lua.load("noise(10)").exec().unwrap();
    walks();
    assert_eq!(format("Play"), "Jouer");
    let one = walks();
    assert!(one >= 20, "{one}");
    for _ in 0..20 {
        lua.load("noise(10)").exec().unwrap();
        assert_eq!(format("Play"), "Jouer");
    }
    // Walked from the read on, the last check would pass 21 rounds of writes.
    let most = walks();
    assert!(most < 64 + 2 * one && 21 * one > 64 + 2 * one, "{most} {one}");
    assert_eq!(text_reads() - before, 0);

    // A write to the table after the cursor moved is still seen.
    world::apply_delta_with_lua(&lua, &world, &json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"kind":"set","sequence":4,"id":"lt","property":"Contents",
            "value":r#"[{"key":"Play","source":"Play","values":{"fr-fr":"Encore"}}]"#}
    ]}), None).unwrap();
    assert_eq!(format("Play"), "Encore");
    assert_eq!(text_reads() - before, 1);
    lua.load("noise(100) workspace.Strings.Name = 'Moved'").exec().unwrap();
    assert_eq!(format("Play"), "Encore");
    assert_eq!(text_reads() - before, 2);
}
