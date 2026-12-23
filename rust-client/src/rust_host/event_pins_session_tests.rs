//! `event_pins` through a whole session receipt: what a batch held still
//! applies when a later step of the same receipt fails.
use super::session::Session;
use serde_json::{json, Value as Json};

fn command(session: &mut Session, request: Json) -> Json {
    serde_json::from_slice(&session.request(&serde_json::to_vec(&request).unwrap()).unwrap()).unwrap()
}

fn session() -> Session {
    let mut session = Session::new();
    let init = command(&mut session, json!({"op":"init","memory_mb":64,"snapshot":{
        "version":1,"sequence":10,"initial_replication_complete":true,
        "services":{"Workspace":"ws","ReplicatedStorage":"rs"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game","server_owned":true},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","server_owned":true,
             "properties":{"SignalBehavior":{"$enum":{"type":"SignalBehavior","value":0}}}},
            {"id":"rs","class_name":"ReplicatedStorage","name":"ReplicatedStorage","parent":"game","server_owned":true},
            {"id":"interp","class_name":"RemoteEvent","name":"Interpolate","parent":"rs","server_owned":true},
            {"id":"rf","class_name":"RemoteFunction","name":"Invoke","parent":"rs","server_owned":true},
            {"id":"ignore","class_name":"Folder","name":"Ray_Ignore","parent":"ws","server_owned":true}
        ]
    }}));
    assert_eq!(init["ok"], true, "{init}");
    let connect = command(&mut session, json!({"op":"execute","source":r#"
        _G.seen = {}
        game:GetService("ReplicatedStorage").Interpolate.OnClientEvent:Connect(function(rocket)
            table.insert(_G.seen, tostring(rocket and rocket:FindFirstChild("Speed") and rocket.Speed.Value))
        end)
    "#}));
    assert_eq!(connect["ok"], true, "{connect}");
    session
}

fn read(session: &mut Session) -> Json {
    let reply = command(session, json!({"op":"execute","source":r#"
        return table.concat(_G.seen, ","), tostring(workspace.Ray_Ignore:FindFirstChild("Rocket"))
    "#}));
    assert_eq!(reply["ok"], true, "{reply}");
    reply["values"].clone()
}

/// A server event that fails to deliver after the batch applied (here a
/// malformed RemoteFunction invocation) leaves the batch in the world; the
/// rocket's removal must still apply once its handler has run.
#[test]
fn a_failed_event_after_the_batch_applied_keeps_its_held_removal() {
    let mut session = session();
    let reply = command(&mut session, json!({"op":"update","delta":{"version":1,"delta":true,"sequence":15,"actions":[
        {"kind":"create","sequence":11,"node":{"id":"rocket","class_name":"Part","name":"Rocket","parent":"ignore","properties":{}}},
        {"kind":"create","sequence":12,"node":{"id":"speed","class_name":"NumberValue","name":"Speed","parent":"rocket","properties":{"Value":120}}},
        {"kind":"event","sequence":13,"id":"interp","name":"OnClientEvent","arguments":[{"$ref":"rocket"}]},
        {"kind":"remove","sequence":14,"id":"rocket"},
        {"kind":"event","sequence":15,"id":"rf","name":"RemoteOnInvokeClient","arguments":[1]}
    ]}}));
    assert_eq!(reply["ok"], false, "{reply}");
    for _ in 0..3 {
        command(&mut session, json!({"op":"poll"}));
    }
    assert_eq!(read(&mut session), json!(["120", "nil"]));
}

/// The plain path: the handler finds the rocket whole and the removal then applies.
#[test]
fn a_session_receipt_holds_the_rocket_for_its_handler() {
    let mut session = session();
    let reply = command(&mut session, json!({"op":"update","delta":{"version":1,"delta":true,"sequence":15,"actions":[
        {"kind":"create","sequence":11,"node":{"id":"rocket","class_name":"Part","name":"Rocket","parent":"ignore","properties":{}}},
        {"kind":"create","sequence":12,"node":{"id":"speed","class_name":"NumberValue","name":"Speed","parent":"rocket","properties":{"Value":120}}},
        {"kind":"event","sequence":13,"id":"interp","name":"OnClientEvent","arguments":[{"$ref":"rocket"}]},
        {"kind":"remove","sequence":14,"id":"rocket"},
        {"kind":"remove","sequence":15,"id":"speed"}
    ]}}));
    assert_eq!(reply["ok"], true, "{reply}");
    command(&mut session, json!({"op":"poll"}));
    assert_eq!(read(&mut session), json!(["120", "nil"]));
}

/// An Actor VM learns of a held removal when the root world applies it: one
/// ChildRemoved, with the rocket already out of the tree, not one at receipt
/// while its world (a copy of the root's) still holds the rocket. A busy root
/// keeps the handler from starting in the receipt's own frame, so the Actors
/// sync while the removal is still held.
#[test]
fn an_actor_sees_a_held_removal_once_when_it_applies() {
    let mut session = Session::new();
    let init = command(&mut session, json!({"op":"init","memory_mb":64,"snapshot":{
        "version":1,"sequence":10,"initial_replication_complete":true,
        "services":{"Workspace":"ws","ReplicatedStorage":"rs"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game","server_owned":true},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","server_owned":true,
             "properties":{"SignalBehavior":{"$enum":{"type":"SignalBehavior","value":0}}}},
            {"id":"rs","class_name":"ReplicatedStorage","name":"ReplicatedStorage","parent":"game","server_owned":true},
            {"id":"interp","class_name":"RemoteEvent","name":"Interpolate","parent":"rs","server_owned":true},
            {"id":"ignore","class_name":"Folder","name":"Ray_Ignore","parent":"ws","server_owned":true},
            {"id":"actor","class_name":"Actor","name":"Effects","parent":"ws","server_owned":true,
             "attributes":{},"attributes_known":true}
        ]
    }}));
    assert_eq!(init["ok"], true, "{init}");
    let connect = command(&mut session, json!({"op":"execute","source":r#"
        _G.seen = {}
        game:GetService("ReplicatedStorage").Interpolate.OnClientEvent:Connect(function(rocket)
            table.insert(_G.seen, tostring(rocket and rocket:FindFirstChild("Speed") and rocket.Speed.Value))
        end)
        run_on_actor(workspace.Effects, [[
            workspace.Ray_Ignore.ChildRemoved:Connect(function(child)
                local log = workspace.Effects:GetAttribute("Log") or ""
                workspace.Effects:SetAttribute("Log", log .. child.Name .. ":" .. tostring(child.Parent) .. ";")
            end)
        ]])
        task.defer(function()
            local start = os.clock()
            while os.clock() - start < 0.3 do end
        end)
    "#}));
    assert_eq!(connect["ok"], true, "{connect}");
    let reply = command(&mut session, json!({"op":"update","timeout_ms":10,"delta":{"version":1,"delta":true,"sequence":15,"actions":[
        {"kind":"create","sequence":11,"node":{"id":"rocket","class_name":"Part","name":"Rocket","parent":"ignore","properties":{}}},
        {"kind":"create","sequence":12,"node":{"id":"speed","class_name":"NumberValue","name":"Speed","parent":"rocket","properties":{"Value":120}}},
        {"kind":"event","sequence":13,"id":"interp","name":"OnClientEvent","arguments":[{"$ref":"rocket"}]},
        {"kind":"remove","sequence":14,"id":"rocket"},
        {"kind":"remove","sequence":15,"id":"speed"}
    ]}}));
    assert_eq!(reply["ok"], true, "{reply}");
    let state = |session: &mut Session| {
        let state = command(session, json!({"op":"execute","timeout_ms":40,"source":r#"
            return table.concat(_G.seen, ","), tostring(workspace.Ray_Ignore:FindFirstChild("Rocket")),
                workspace.Effects:GetAttribute("Log") or ""
        "#}));
        assert_eq!(state["completed"], true, "{state}");
        state["values"].clone()
    };
    // Still busy: the handler has not run and the rocket is held, for the Actor too.
    assert_eq!(state(&mut session), json!(["", "Rocket", ""]));
    for _ in 0..200 {
        command(&mut session, json!({"op":"poll","timeout_ms":20}));
        if state(&mut session)[0] != "" {
            break;
        }
    }
    command(&mut session, json!({"op":"poll"}));
    command(&mut session, json!({"op":"poll"}));
    assert_eq!(state(&mut session), json!(["120", "nil", "Rocket:nil;"]));
}
