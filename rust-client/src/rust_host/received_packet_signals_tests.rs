//! Signals a received packet fires run before the next packet is applied in
//! an Immediate place (Workspace.SignalBehavior Default/Immediate), as on a
//! real 0.751 client, even when several packets are applied between frames.
//! Arsenal: the server creates a rocket with a `Speed` NumberValue, fires
//! `Interpolate` with it, and destroys it a few packets later; the handler
//! reads `rocket.Speed.Value` first.
use super::*;

fn command(session: &mut Session, request: Json) -> Json {
    serde_json::from_slice(&session.request(&serde_json::to_vec(&request).unwrap()).unwrap()).unwrap()
}

fn session(behavior: Option<i64>) -> Session {
    let mut workspace = json!({"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}});
    if let Some(value) = behavior {
        workspace["properties"]["SignalBehavior"] = json!({"$enum":{"type":"SignalBehavior","value":value}});
    }
    let mut session = Session::new();
    let init = command(&mut session, json!({"op":"init","memory_mb":32,"snapshot":{
        "version":1,"sequence":0,"services":{"Workspace":"ws"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            workspace,
            {"id":"remote","class_name":"RemoteEvent","name":"Interpolate","parent":"ws","server_owned":true}
        ]}}));
    assert_eq!(init["ok"], true, "{init}");
    let result = command(&mut session, json!({"op":"execute","source":r#"
        seen = {}
        workspace.Interpolate.OnClientEvent:Connect(function(rocket)
            if rocket == nil then table.insert(seen, "nil") return end
            local speed = rocket:FindFirstChild("Speed")
            table.insert(seen, (rocket.Parent and rocket.Parent.Name or "noparent") .. ":" .. (speed and tostring(speed.Value) or "nospeed"))
        end)
    "#}));
    assert_eq!(result["ok"], true, "{result}");
    session
}

/// Packet 1 creates the rocket (with Speed) and fires the remote with it; packet
/// 2 destroys it. Both are applied before the frame runs.
fn receive_rocket_then_destroy(session: &mut Session) -> Vec<String> {
    let packets = [
        json!({"version":1,"delta":true,"sequence":3,"actions":[
            {"kind":"create","sequence":1,"node":{"id":"rocket","class_name":"Part","name":"Rocket","parent":"ws",
                "properties":{},"server_owned":true,"received_creation_complete":true}},
            {"kind":"create","sequence":2,"node":{"id":"speed","class_name":"NumberValue","name":"Speed","parent":"rocket",
                "properties":{"Value":120},"server_owned":true,"received_creation_complete":true}},
            {"kind":"event","sequence":3,"id":"remote","name":"OnClientEvent","arguments":[{"$ref":"rocket"}]}
        ]}),
        json!({"version":1,"delta":true,"sequence":4,"actions":[
            {"kind":"remove","sequence":4,"id":"rocket"}
        ]}),
    ];
    for packet in packets {
        let reply = command(session, json!({"op":"update","timeout_ms":50,"delta":packet,"defer_script_step":true}));
        assert_eq!(reply["ok"], true, "{reply}");
    }
    let reply = command(session, json!({"op":"poll","timeout_ms":50}));
    assert_eq!(reply["ok"], true, "{reply}");
    let seen: mlua::Table = session.vm.as_ref().unwrap().authored_environment.get("seen").unwrap();
    seen.sequence_values::<String>().map(Result::unwrap).collect()
}

/// One packet: create the rocket, fire the remote with it, then remove it.
fn receive_rocket_fired_and_removed_in_one_packet(session: &mut Session) -> Vec<String> {
    let packet = json!({"version":1,"delta":true,"sequence":5,"actions":[
        {"kind":"create","sequence":1,"node":{"id":"rocket","class_name":"Part","name":"Rocket","parent":"ws",
            "properties":{},"server_owned":true,"received_creation_complete":true}},
        {"kind":"create","sequence":2,"node":{"id":"speed","class_name":"NumberValue","name":"Speed","parent":"rocket",
            "properties":{"Value":120},"server_owned":true,"received_creation_complete":true}},
        {"kind":"event","sequence":3,"id":"remote","name":"OnClientEvent","arguments":[{"$ref":"rocket"}]},
        {"kind":"remove","sequence":5,"id":"rocket"}
    ]});
    let reply = command(session, json!({"op":"update","timeout_ms":50,"delta":packet,"defer_script_step":true}));
    assert_eq!(reply["ok"], true, "{reply}");
    let reply = command(session, json!({"op":"poll","timeout_ms":50}));
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(command(session, json!({"op":"execute","source":"return workspace:FindFirstChild('Rocket') == nil"}))["values"][0], true);
    let seen: mlua::Table = session.vm.as_ref().unwrap().authored_environment.get("seen").unwrap();
    seen.sequence_values::<String>().map(Result::unwrap).collect()
}

#[test]
fn a_remote_argument_removed_later_in_the_same_packet_still_arrives() {
    // Immediate: the handler runs at the event, before the removal.
    let mut immediate = session(Some(0));
    assert_eq!(receive_rocket_fired_and_removed_in_one_packet(&mut immediate), ["Workspace:120"]);
    // Deferred: the argument still resolves at the event; the handler runs
    // later and finds it destroyed.
    let mut deferred = session(Some(2));
    assert_eq!(receive_rocket_fired_and_removed_in_one_packet(&mut deferred), ["noparent:nospeed"]);
}

#[test]
fn a_packet_is_cut_only_after_a_run_of_events_followed_by_changes() {
    let action = |kind: &str, sequence: u64| json!({"kind":kind,"sequence":sequence,"id":"x"});
    let packet = |actions: Vec<Json>| json!({"version":1,"delta":true,"sequence":9,"actions":actions,"display":{"size":[1,1]}});
    assert!(split_after_events(&packet(vec![action("set", 1), action("event", 2), action("event", 3)]), None).is_none());
    assert!(split_after_events(&packet(vec![action("set", 1), action("set", 2)]), None).is_none());
    let parts = split_after_events(&packet(vec![
        action("set", 1), action("event", 2), action("event", 3), action("remove", 4), action("event", 5), action("set", 6),
    ]), None).unwrap();
    let shape: Vec<(u64, usize, bool)> = parts.iter()
        .map(|p| (p["sequence"].as_u64().unwrap(), p["actions"].as_array().unwrap().len(), p.get("display").is_some()))
        .collect();
    assert_eq!(shape, [(3, 3, false), (5, 2, false), (9, 1, true)]);
    // A packet that binds the session is applied whole.
    let mut bound = packet(vec![action("event", 1), action("set", 2)]);
    bound["local_player"] = json!("p");
    assert!(split_after_events(&bound, None).is_none());
    // Out-of-order sequences across a cut: applied whole.
    assert!(split_after_events(&packet(vec![action("set", 4), action("event", 2), action("set", 3)]), None).is_none());
}

#[test]
fn a_packet_cut_sends_new_script_sources_with_its_first_part() {
    let packet = json!({"version":1,"delta":true,"sequence":3,"actions":[
        {"kind":"create","sequence":1,"node":{"id":"m","class_name":"ModuleScript","name":"M","parent":"ws","properties":{}}},
        {"kind":"event","sequence":2,"id":"remote","name":"OnClientEvent","arguments":[{"$ref":"m"}]},
        {"kind":"remove","sequence":3,"id":"old"}
    ],"script_sources":{"$catalog_delta":true,"upsert":{"m":{"source":"return 1"}},"remove":["old","m"]}});
    let parts = split_after_events(&packet, None).unwrap();
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0]["script_sources"], json!({"$catalog_delta":true,"upsert":{"m":{"source":"return 1"}},"remove":[]}));
    // "m" is replaced, not removed: only "old" goes, after the actions.
    assert_eq!(parts[1]["script_sources"], json!({"$catalog_delta":true,"upsert":{},"remove":["old"]}));
}

/// A projected view holds the end of the packet. An instance it still has
/// that is written on both sides of a cut keeps that cut from happening; one
/// the packet removes (the Arsenal rocket) does not.
#[test]
fn a_projected_instance_written_on_both_sides_of_an_event_keeps_the_packet_whole() {
    use crate::{
        engine_world_projection::ProjectionContext,
        engine_world_view::{SharedProjectedWorldView, SharedWorldView},
    };
    use rove_client_core::{schema::Schema, world::WorldStore};
    let store = WorldStore::from_snapshot(&json!({
        "version": 1, "sequence": 1, "services": {"Workspace": "ws"},
        "nodes": [
            {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
            {"id":"kept","class_name":"Part","name":"Kept","parent":"ws","properties":{}}
        ]
    })).unwrap();
    let schema = Schema {
        version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![], events: vec![],
        strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0,
    };
    let view: SharedProjectedWorldView = SharedWorldView::projected(
        store.view(),
        ProjectionContext::new(&schema, std::collections::HashMap::new()).unwrap(),
    );
    let create = |id: &str, sequence: u64| json!({"kind":"create","sequence":sequence,
        "node":{"id":id,"class_name":"Part","name":id,"parent":"ws","properties":{}}});
    let set = |id: &str, sequence: u64| json!({"kind":"set","sequence":sequence,"id":id,"fields":{"Name":"x"}});
    let event = |sequence: u64| json!({"kind":"event","sequence":sequence,"id":"remote","name":"OnClientEvent","arguments":[]});
    let remove = |id: &str, sequence: u64| json!({"kind":"remove","sequence":sequence,"id":id});
    let packet = |actions: Vec<Json>| json!({"version":1,"delta":true,"sequence":9,"actions":actions});
    // Kept is still in the view and written before and after the event.
    assert!(split_after_events(&packet(vec![create("kept", 2), event(3), set("kept", 4)]), Some(&view)).is_none());
    // The rocket is gone from the view by the end of the packet.
    let parts = split_after_events(&packet(vec![create("rocket", 2), event(3), set("rocket", 4), remove("rocket", 5)]),
        Some(&view)).unwrap();
    assert_eq!(parts.len(), 2);
    // Kept written only after the event: still cut.
    assert!(split_after_events(&packet(vec![create("rocket", 2), event(3), set("kept", 4)]), Some(&view)).is_some());
    // Only the guarded cut is dropped; a later safe one stays.
    let parts = split_after_events(&packet(vec![
        set("kept", 2), event(3), set("kept", 4), event(5), remove("rocket", 6),
    ]), Some(&view)).unwrap();
    assert_eq!(parts.iter().map(|p| p["actions"].as_array().unwrap().len()).collect::<Vec<_>>(), [4, 1]);
}

#[test]
fn immediate_place_runs_a_remote_handler_before_the_next_packet_destroys_its_argument() {
    for behavior in [0, 1] {
        let mut session = session(Some(behavior));
        assert_eq!(receive_rocket_then_destroy(&mut session), ["Workspace:120"], "SignalBehavior {behavior}");
    }
}

#[test]
fn deferred_place_still_runs_received_handlers_at_the_next_frame() {
    for behavior in [None, Some(2)] {
        let mut session = session(behavior);
        // Deferred: the handler resumes at the frame, after packet 2 was applied.
        assert_eq!(receive_rocket_then_destroy(&mut session), ["noparent:nospeed"], "SignalBehavior {behavior:?}");
    }
}

#[test]
fn an_error_in_a_handler_run_at_the_packet_reaches_task_errors() {
    let mut session = session(Some(0));
    let result = command(&mut session, json!({"op":"execute","source":r#"
        workspace.Interpolate.OnClientEvent:Connect(function(rocket) error("no " .. rocket.Name .. " speed") end)
    "#}));
    assert_eq!(result["ok"], true, "{result}");
    let packet = json!({"version":1,"delta":true,"sequence":2,"actions":[
        {"kind":"create","sequence":1,"node":{"id":"rocket","class_name":"Part","name":"Rocket","parent":"ws",
            "properties":{},"server_owned":true,"received_creation_complete":true}},
        {"kind":"event","sequence":2,"id":"remote","name":"OnClientEvent","arguments":[{"$ref":"rocket"}]}
    ]});
    let reply = command(&mut session, json!({"op":"update","timeout_ms":50,"delta":packet,"defer_script_step":true}));
    assert_eq!(reply["script_step_deferred"], true, "{reply}");
    let reply = command(&mut session, json!({"op":"poll","timeout_ms":50}));
    let errors = reply["task_errors"].as_array().unwrap();
    assert!(errors.iter().any(|e| e.as_str().unwrap().contains("no Rocket speed")), "{reply}");
}
