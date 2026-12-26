//! Native `live_chat_<verb>` requests (see live.rs) for the app's chat panel
//! (rust-client live_ops/chat.rs), and the stream of chat messages this
//! client records (`push`, called by text_chat's `record_entry`).
//!
//! - `send {text, channel?, to?, typed?}`: says `text` the way the chat bar
//!   does. TextChatService: the chat bar's path (`text_chat::send_text`, the
//!   engine code behind TextChannel:SendInternalAsync, which the real client's
//!   ExperienceChat CoreScript calls on Enter), into the input bar's target
//!   channel unless `channel`/`to` name another. Legacy chat:
//!   `DefaultChatSystemChatEvents.SayMessageRequest:FireServer(text, "All")`
//!   (the legacy ChatBar's MessageSender). Replies with the status the send
//!   had before the server answered (Sending, or the local refusal).
//! - `log {limit?, since?}`: the messages this session recorded.
//! - `channels {}`: the channels this player can see, and which it can send in.
//!
//! A message, as the app sees it: `{time, channel, from, display_name,
//! user_id, text, prefix, status, message_id, place_id, job_id, mine, kind}`.
use super::{
    text_chat,
    world::{self, WorldRef},
};
use mlua::{Lua, Value};
use serde_json::{json, Value as Json};
use std::{cell::RefCell, collections::VecDeque};

/// Messages waiting for the stream at most (older ones are dropped and
/// counted, never queued without bound).
pub const OUTBOX_LIMIT: usize = 256;
/// A streamed or listed message's text is cut to this many characters.
pub const TEXT_LIMIT: usize = 1000;
/// The longest message a client may send (Roblox's chat limit).
pub const MAX_SEND_CHARS: usize = text_chat::MAX_MESSAGE_CHARS;

#[derive(Default)]
struct Outbox {
    /// Recording for the stream (set on the VM owner thread by the first
    /// live chat tick of a session; a client without live control records none).
    armed: bool,
    messages: VecDeque<Json>,
    dropped: u64,
}

thread_local!(static OUTBOX: RefCell<Outbox> = RefCell::default());

/// Start (or, after `reset`, restart) recording messages for the stream.
pub fn arm() {
    OUTBOX.with(|o| o.borrow_mut().armed = true);
}

/// Forget the stream (the session's VM ended).
pub fn reset() {
    OUTBOX.with(|o| *o.borrow_mut() = Outbox::default());
}

/// Up to `max` recorded messages, oldest first, and how many were dropped
/// (outbox full) since the last call.
pub fn drain(max: usize) -> (Vec<Json>, u64) {
    OUTBOX.with(|o| {
        let mut o = o.borrow_mut();
        let n = o.messages.len().min(max);
        let messages = o.messages.drain(..n).collect();
        (messages, std::mem::take(&mut o.dropped))
    })
}

/// Whether messages wait (cheap; the tick checks it every frame).
pub fn pending() -> bool {
    OUTBOX.with(|o| {
        let o = o.borrow();
        !o.messages.is_empty() || o.dropped > 0
    })
}

/// One message text_chat recorded (`record_entry`'s entry, with its place
/// and server), for the stream.
pub(super) fn push(entry: &Json, me: Option<i64>) {
    OUTBOX.with(|o| {
        let mut o = o.borrow_mut();
        if !o.armed {
            return;
        }
        if o.messages.len() >= OUTBOX_LIMIT {
            o.messages.pop_front();
            o.dropped += 1;
        }
        o.messages.push_back(message(entry, me));
    });
}

#[cfg(test)]
pub fn push_for_test(entry: &Json, me: Option<i64>) {
    push(entry, me);
}

/// A recorded entry as the app sees it. `mine`: this client sent it (its
/// own send, a refusal, or the server's copy of its message).
pub fn message(entry: &Json, me: Option<i64>) -> Json {
    let kind = entry["kind"].as_str().unwrap_or("received");
    let mine = matches!(kind, "sent" | "refused")
        || (me.is_some() && entry["user_id"].as_i64() == me);
    let text: String = entry["text"].as_str().unwrap_or("").chars().take(TEXT_LIMIT).collect();
    json!({
        "time": entry["time"],
        "channel": entry["channel"],
        "from": entry["from"],
        "display_name": entry["display_name"],
        "user_id": entry["user_id"],
        "text": text,
        "prefix": entry["prefix"],
        "status": entry["status"],
        "message_id": entry["message_id"],
        "place_id": entry["place_id"],
        "job_id": entry["job_id"],
        "mine": mine,
        "kind": kind,
    })
}

pub fn request(lua: &Lua, world: &WorldRef, verb: &str, command: &Json) -> Result<Json, String> {
    let result = match verb {
        "log" => Ok(log(lua, world, command)),
        "channels" => Ok(channels(world)),
        "send" => send(lua, world, command),
        _ => return Err(format!("unsupported live request: chat_{verb}")),
    };
    // Runtime::call's reply envelope. A refusal is an answer too (`refused`):
    // an `ok: false` reply would go to the client's console as a script error.
    Ok(match result {
        Ok(data) => json!({"ok": true, "values": [], "data": data}),
        Err(refused) => json!({"ok": true, "values": [], "refused": refused}),
    })
}

fn log(lua: &Lua, ctx: &WorldRef, command: &Json) -> Json {
    let limit = command["limit"].as_u64().map_or(100, |n| n.clamp(1, 500)) as usize;
    let since = command["since"].as_f64().filter(|t| t.is_finite());
    let me = text_chat::local_user_id(ctx);
    let messages: Vec<Json> = text_chat::recent_messages(lua, ctx, limit, since)
        .iter()
        .map(|e| message(e, me))
        .collect();
    json!({"messages": messages})
}

/// Which chat the game runs: TextChatService, or the legacy Lua chat (its
/// ChatVersion says LegacyChatService and its remotes are there).
enum ChatKind {
    TextChat(String),
    Legacy(String),
    None,
}

fn chat_kind(ctx: &WorldRef) -> ChatKind {
    let service = text_chat::service_id(ctx);
    let legacy_version = service
        .as_deref()
        .and_then(|id| world::stored_property(ctx, id, "ChatVersion"))
        .and_then(|v| v.as_i64().or_else(|| v.pointer("/$enum/value").and_then(Json::as_i64)))
        == Some(0);
    let legacy = legacy_remote(ctx);
    match (service, legacy) {
        (_, Some(remote)) if legacy_version => ChatKind::Legacy(remote),
        (Some(service), _) if channels_folder(ctx, &service).is_some() => ChatKind::TextChat(service),
        (_, Some(remote)) => ChatKind::Legacy(remote),
        _ => ChatKind::None,
    }
}

fn channels_folder(ctx: &WorldRef, service: &str) -> Option<String> {
    ctx.borrow().first_child_named(service, "TextChannels")
}

/// ReplicatedStorage.DefaultChatSystemChatEvents.SayMessageRequest, the
/// legacy chat's send remote, when the server replicated it.
fn legacy_remote(ctx: &WorldRef) -> Option<String> {
    let world = ctx.borrow();
    let storage = world.services.get("ReplicatedStorage")?.clone();
    let events = world.first_child_named(&storage, "DefaultChatSystemChatEvents")?;
    let remote = world.first_child_named(&events, "SayMessageRequest")?;
    (world.nodes.class_name(&remote) == Some("RemoteEvent") && world.nodes.server_owned(&remote) == Some(true))
        .then_some(remote)
}

fn text_channels(ctx: &WorldRef, service: &str) -> Vec<String> {
    let Some(folder) = channels_folder(ctx, service) else { return vec![] };
    world::children(ctx, &folder)
        .into_iter()
        .filter(|id| text_chat::class_of(ctx, id).as_deref() == Some("TextChannel"))
        .collect()
}

fn can_send(ctx: &WorldRef, channel: &str) -> bool {
    text_chat::local_text_source(ctx, channel).is_some_and(|source| {
        world::get_property(ctx, &source, "CanSend").ok().and_then(|v| v.as_bool()) != Some(false)
    })
}

fn channels(ctx: &WorldRef) -> Json {
    match chat_kind(ctx) {
        ChatKind::TextChat(service) => {
            let list: Vec<Json> = text_channels(ctx, &service)
                .iter()
                .map(|id| json!({"name": text_chat::node_name(ctx, id), "can_send": can_send(ctx, id)}))
                .collect();
            json!(list)
        }
        ChatKind::Legacy(_) => json!([{"name": "All", "can_send": true}]),
        ChatKind::None => json!([]),
    }
}

/// The channel a send goes to: the chat bar's target (`general`, the
/// default), the player's team channel (`team`), a whisper with `to`, or a
/// TextChannel by name.
fn target_channel(ctx: &WorldRef, service: &str, channel: Option<&str>, to: Option<&str>) -> Result<String, String> {
    if let Some(to) = to {
        return text_chat::choose_default_channel(ctx, service, Some(to)).ok_or_else(|| {
            format!("There's no whisper chat with {to} here yet; send \"/w {to}\" to start one")
        });
    }
    match channel.unwrap_or("general") {
        "general" => {
            let bar = ctx.borrow().first_child_of_class(service, "ChatInputBarConfiguration");
            let target = bar
                .and_then(|bar| world::stored_property(ctx, &bar, "TargetTextChannel"))
                .and_then(|v| v.get("$ref").and_then(Json::as_str).map(str::to_owned))
                .filter(|id| text_chat::class_of(ctx, id).as_deref() == Some("TextChannel"));
            target
                .or_else(|| {
                    let folder = channels_folder(ctx, service)?;
                    ctx.borrow().first_child_named(&folder, "RBXGeneral")
                })
                .ok_or_else(|| "This game has no general chat channel".to_owned())
        }
        "team" => text_chat::choose_default_channel(ctx, service, None)
            .ok_or_else(|| "This player has no team chat here".to_owned()),
        name => text_channels(ctx, service)
            .into_iter()
            .find(|id| text_chat::node_name(ctx, id) == name)
            .ok_or_else(|| format!("There's no chat channel called {name} here")),
    }
}

fn send(lua: &Lua, ctx: &WorldRef, command: &Json) -> Result<Json, String> {
    let text = command["text"].as_str().ok_or("Give the text to send")?;
    if text.trim().is_empty() {
        return Err("The message is empty".into());
    }
    // (Longer than Roblox's 200 characters: refused as MessageTooLong below,
    // as the chat would; the request itself is at most 32 KiB.)
    let channel = command["channel"].as_str().filter(|c| !c.is_empty());
    let to = command["to"].as_str().filter(|t| !t.trim().is_empty());
    let typed = command["typed"].as_bool().unwrap_or(false);
    match chat_kind(ctx) {
        ChatKind::TextChat(service) => {
            let target = target_channel(ctx, &service, channel, to)?;
            let sent = text_chat::send_text(lua, ctx, &target, text.to_owned(), String::new(), typed)
                .map_err(|e| plain_error(&e))?;
            let status = if sent.local_command { "LocalCommand" } else { text_chat::status_name(sent.status) };
            Ok(json!({
                "status": status,
                "message_id": sent.message_id,
                "channel": text_chat::node_name(ctx, &target),
                "chat_version": "TextChatService",
            }))
        }
        ChatKind::Legacy(remote) => {
            if to.is_some() {
                return Err("Whispers in this game's chat start with \"/w name\" in the message".into());
            }
            let channel = channel.filter(|c| *c != "general").unwrap_or("All");
            // The legacy chat bar stops at its MaximumMessageLength (200).
            if text.chars().count() > MAX_SEND_CHARS {
                return Ok(json!({"status": "MessageTooLong", "message_id": null, "channel": channel, "chat_version": "LegacyChatService"}));
            }
            let remote = world::instance(lua, ctx, &remote).map_err(|e| plain_error(&e))?;
            let fire: mlua::Function = lua
                .load("local remote, text, channel = ...; remote:FireServer(text, channel)")
                .set_name("=[C]")
                .into_function()
                .map_err(|e| plain_error(&e))?;
            fire.call::<()>((remote, Value::String(lua.create_string(text).map_err(|e| e.to_string())?), channel))
                .map_err(|e| plain_error(&e))?;
            Ok(json!({"status": "Sending", "message_id": null, "channel": channel, "chat_version": "LegacyChatService"}))
        }
        ChatKind::None => Err("This game has no chat Rove can find".into()),
    }
}

fn plain_error(error: &mlua::Error) -> String {
    let text = error.to_string();
    text.lines().next().unwrap_or("The chat refused the message").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rust_host::{
        scheduler::{self, Scheduler},
        world::World,
    };
    use std::rc::Rc;

    const ME: i64 = 12093424022;
    const OTHER: i64 = 11883406876;

    /// A live session's chat as the server sends it (see text_chat's tests):
    /// RBXGeneral and RBXSystem with our TextSource and another player's,
    /// the V4 send signature, plus `extra` nodes.
    fn world(extra: Vec<Json>, services: Json) -> (Lua, WorldRef) {
        let mut snapshot = json!({"version":1,"sequence":3,"persistent":true,
            "services":services,
            "local_player":"me",
            "class_event_signatures":{"TextChatService":{
                "ClientToServerMessageReplicateSignalV4":[2,2,2,28,28,9,9,2,2]}},
            "nodes":[
                {"id":"game","class_name":"DataModel","name":"game","server_owned":true,"properties":{}},
                {"id":"players","class_name":"Players","name":"Players","parent":"game","server_owned":true,"properties":{}},
                {"id":"me","class_name":"Player","name":"EvXx4149385","parent":"players","server_owned":true,"properties":{"UserId":ME,"DisplayName":"Ev","Neutral":false}},
                {"id":"them","class_name":"Player","name":"RavenPaws72","parent":"players","server_owned":true,"properties":{"UserId":OTHER,"DisplayName":"Raven"}},
                {"id":"tcs","class_name":"TextChatService","name":"TextChatService","parent":"game","server_owned":true,"properties":{}},
                {"id":"folder","class_name":"Folder","name":"TextChannels","parent":"tcs","server_owned":true,"properties":{}},
                {"id":"general","class_name":"TextChannel","name":"RBXGeneral","parent":"folder","server_owned":true,"properties":{}},
                {"id":"system","class_name":"TextChannel","name":"RBXSystem","parent":"folder","server_owned":true,"properties":{}},
                {"id":"src_me","class_name":"TextSource","name":"EvXx4149385","parent":"general","server_owned":true,"properties":{"UserIdReplicated":ME,"CanSend":true}},
                {"id":"src_them","class_name":"TextSource","name":"RavenPaws72","parent":"general","server_owned":true,"properties":{"UserIdReplicated":OTHER,"CanSend":true}},
                {"id":"sys_me","class_name":"TextSource","name":"EvXx4149385","parent":"system","server_owned":true,"properties":{"UserIdReplicated":ME,"CanSend":false}}
            ]});
        snapshot["nodes"].as_array_mut().unwrap().extend(extra);
        let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
        let lua = Lua::new();
        let sched = Rc::new(RefCell::new(Scheduler::new()));
        scheduler::install(&lua, &sched).unwrap();
        crate::rust_host::install_bindings(&lua, &ctx).unwrap();
        (lua, ctx)
    }

    fn chat_world(extra: Vec<Json>) -> (Lua, WorldRef) {
        world(extra, json!({"TextChatService":"tcs","Players":"players"}))
    }

    fn sent(ctx: &WorldRef) -> Vec<Json> {
        ctx.borrow().effects.get("remote_server_events").and_then(Json::as_array).cloned().unwrap_or_default()
    }

    fn call(lua: &Lua, ctx: &WorldRef, verb: &str, args: Json) -> Result<Json, String> {
        let reply = request(lua, ctx, verb, &args)?;
        assert_eq!((reply["ok"].clone(), reply["values"].clone()), (json!(true), json!([])), "the runtime's reply envelope");
        match reply["refused"].as_str() {
            Some(refused) => Err(refused.to_owned()),
            None => Ok(reply["data"].clone()),
        }
    }

    #[test]
    fn a_typed_send_takes_the_chat_bars_path_and_is_verified() {
        let (lua, ctx) = chat_world(vec![]);
        let reply = call(&lua, &ctx, "send", json!({"text": "hi", "typed": true})).unwrap();
        assert_eq!((reply["status"].as_str(), reply["channel"].as_str()), (Some("Sending"), Some("RBXGeneral")));
        assert_eq!(reply["chat_version"], "TextChatService");
        let id = reply["message_id"].as_str().unwrap();
        assert!(id.starts_with(&format!("{ME}-{{")), "{id}");
        let rows = sent(&ctx);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["event"], "ClientToServerMessageReplicateSignalV4");
        let args = rows[0]["arguments"].as_array().unwrap();
        assert_eq!((&args[0], &args[2], &args[3], &args[4]), (&json!("hi"), &json!(id), &json!({"$ref":"src_me"}), &json!({"$ref":"general"})));
        // verified: a person typed it.
        assert_eq!(args[5], json!(true));
        // A send the person didn't type (an API call, an automation) isn't.
        call(&lua, &ctx, "send", json!({"text": "hello"})).unwrap();
        assert_eq!(sent(&ctx)[1]["arguments"][5], json!(false));
        // Both are in the log as this client's own.
        let log = call(&lua, &ctx, "log", json!({})).unwrap();
        let messages = log["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert!(messages.iter().all(|m| m["mine"] == true && m["kind"] == "sent"));
        assert_eq!(messages[0]["message_id"], json!(id));
    }

    #[test]
    fn local_refusals_come_back_as_the_messages_status() {
        let (lua, ctx) = chat_world(vec![]);
        let long = "a".repeat(201);
        assert_eq!(call(&lua, &ctx, "send", json!({"text": long})).unwrap()["status"], "MessageTooLong");
        let system = call(&lua, &ctx, "send", json!({"text": "x", "channel": "RBXSystem"})).unwrap();
        assert_eq!(system["status"], "InvalidTextChannelPermissions");
        for n in 0..10 {
            assert_eq!(call(&lua, &ctx, "send", json!({"text": format!("m{n}")})).unwrap()["status"], "Sending");
        }
        assert_eq!(call(&lua, &ctx, "send", json!({"text": "one more"})).unwrap()["status"], "Floodchecked");
        assert_eq!(sent(&ctx).len(), 10);
        assert!(call(&lua, &ctx, "send", json!({"text": "  "})).is_err());
    }

    #[test]
    fn sends_go_to_the_input_bars_target_the_team_or_a_whisper() {
        let (lua, ctx) = chat_world(vec![
            json!({"id":"bar","class_name":"ChatInputBarConfiguration","name":"ChatInputBarConfiguration","parent":"tcs","properties":{"TargetTextChannel":{"$ref":"team"}}}),
            json!({"id":"team","class_name":"TextChannel","name":"RBXTeamBright red","parent":"folder","server_owned":true,"properties":{}}),
            json!({"id":"red","class_name":"TextSource","name":"Me","parent":"team","server_owned":true,"properties":{"UserIdReplicated":ME,"CanSend":true}}),
            json!({"id":"whisper","class_name":"TextChannel","name":format!("RBXWhisper:{OTHER}_{ME}"),"parent":"folder","server_owned":true,"properties":{}}),
            json!({"id":"w_me","class_name":"TextSource","name":"Me","parent":"whisper","server_owned":true,"properties":{"UserIdReplicated":ME,"CanSend":true}}),
            json!({"id":"w_them","class_name":"TextSource","name":"Other","parent":"whisper","server_owned":true,"properties":{"UserIdReplicated":OTHER,"CanSend":true}}),
        ]);
        world::set_engine_property(&ctx, "me", "TeamColor", json!({"$brickcolor":21}), None).unwrap();
        // "general" is wherever the chat bar would send.
        assert_eq!(call(&lua, &ctx, "send", json!({"text": "a"})).unwrap()["channel"], "RBXTeamBright red");
        assert_eq!(call(&lua, &ctx, "send", json!({"text": "b", "channel": "RBXGeneral"})).unwrap()["channel"], "RBXGeneral");
        assert_eq!(call(&lua, &ctx, "send", json!({"text": "c", "channel": "team"})).unwrap()["channel"], "RBXTeamBright red");
        assert_eq!(call(&lua, &ctx, "send", json!({"text": "d", "to": "Raven"})).unwrap()["channel"], format!("RBXWhisper:{OTHER}_{ME}"));
        assert!(call(&lua, &ctx, "send", json!({"text": "e", "to": "Nobody"})).unwrap_err().contains("/w Nobody"));
        assert!(call(&lua, &ctx, "send", json!({"text": "f", "channel": "Nowhere"})).unwrap_err().contains("Nowhere"));
        let nodes: Vec<Json> = sent(&ctx).iter().map(|row| row["arguments"][4]["$ref"].clone()).collect();
        assert_eq!(nodes, [json!("team"), json!("general"), json!("team"), json!("whisper")]);
        let channels = call(&lua, &ctx, "channels", json!({})).unwrap();
        let can_send: Vec<(String, bool)> = channels.as_array().unwrap().iter()
            .map(|c| (c["name"].as_str().unwrap().to_owned(), c["can_send"].as_bool().unwrap())).collect();
        assert!(can_send.contains(&("RBXGeneral".into(), true)) && can_send.contains(&("RBXSystem".into(), false)), "{can_send:?}");
    }

    #[test]
    fn legacy_chat_sends_through_say_message_request() {
        let (lua, ctx) = world(vec![
            json!({"id":"rs","class_name":"ReplicatedStorage","name":"ReplicatedStorage","parent":"game","server_owned":true,"properties":{}}),
            json!({"id":"events","class_name":"Folder","name":"DefaultChatSystemChatEvents","parent":"rs","server_owned":true,"properties":{}}),
            json!({"id":"say","class_name":"RemoteEvent","name":"SayMessageRequest","parent":"events","server_owned":true,"properties":{}}),
        ], json!({"TextChatService":"tcs","Players":"players","ReplicatedStorage":"rs"}));
        world::set_engine_property(&ctx, "tcs", "ChatVersion", json!(0), None).unwrap();
        let reply = call(&lua, &ctx, "send", json!({"text": "hi", "typed": true})).unwrap();
        assert_eq!((reply["status"].as_str(), reply["channel"].as_str(), reply["chat_version"].as_str()),
            (Some("Sending"), Some("All"), Some("LegacyChatService")));
        let rows = sent(&ctx);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["node"], "say");
        assert_eq!(rows[0]["arguments"], json!(["hi", "All"]));
        assert_eq!(call(&lua, &ctx, "send", json!({"text": "a".repeat(201)})).unwrap()["status"], "MessageTooLong");
        assert_eq!(sent(&ctx).len(), 1);
        assert_eq!(call(&lua, &ctx, "channels", json!({})).unwrap(), json!([{"name":"All","can_send":true}]));
    }

    #[test]
    fn legacy_chat_messages_stream_with_their_speaker_and_channel() {
        reset();
        let (lua, ctx) = world(vec![
            json!({"id":"rs","class_name":"ReplicatedStorage","name":"ReplicatedStorage","parent":"game","server_owned":true,"properties":{}}),
            json!({"id":"events","class_name":"Folder","name":"DefaultChatSystemChatEvents","parent":"rs","server_owned":true,"properties":{}}),
            json!({"id":"done","class_name":"RemoteEvent","name":"OnMessageDoneFiltering","parent":"events","server_owned":true,"properties":{}}),
        ], json!({"TextChatService":"tcs","Players":"players","ReplicatedStorage":"rs"}));
        arm();
        // The legacy chat's OnMessageDoneFiltering(messageData, channel).
        let data = json!([{"$remote_map":[["FromSpeaker","RavenPaws72"],["Message","sup"],["SpeakerUserId",OTHER],
            ["OriginalChannel","All"],["MessageType","Message"],["ID",77]]}, "All"]);
        text_chat::record_legacy(&lua, &ctx, "done", &data);
        let (messages, _) = drain(5);
        assert_eq!(messages.len(), 1);
        let m = &messages[0];
        assert_eq!((m["kind"].as_str(), m["from"].as_str(), m["text"].as_str(), m["channel"].as_str()), (Some("legacy"), Some("RavenPaws72"), Some("sup"), Some("All")));
        assert_eq!((m["user_id"].as_i64(), m["mine"].as_bool(), m["message_id"].as_str()), (Some(OTHER), Some(false), Some("77")));
        assert!(m["time"].as_f64().is_some_and(|t| t > 1.7e9));
        reset();
    }
    #[test]
    fn recorded_messages_stream_as_the_app_sees_them() {
        reset();
        let (lua, ctx) = chat_world(vec![]);
        // Not armed: a client without live control records nothing for it.
        let delta = |text: &str| json!({"version":1,"delta":true,"sequence":9,"actions":[
            {"sequence":9,"kind":"event","id":"tcs","name":"ServerToClientMessageReplicateSignalV2","arguments":[{
                "text":text,"messageId":format!("{OTHER}-{text}"),"textSource":{"$ref":"src_them"},
                "textChannel":{"$ref":"general"},"timestamp":1764950000123i64,"status":2}]}]});
        crate::rust_host::remotes::process_delta_events(&lua, &ctx, &delta("early"), 3).unwrap();
        assert!(!pending());
        arm();
        crate::rust_host::remotes::process_delta_events(&lua, &ctx, &delta("hello"), 3).unwrap();
        call(&lua, &ctx, "send", json!({"text": "hi"})).unwrap();
        let (messages, dropped) = drain(10);
        assert_eq!(dropped, 0);
        assert_eq!(messages.len(), 2);
        let m = &messages[0];
        assert_eq!((m["text"].as_str(), m["from"].as_str(), m["display_name"].as_str()), (Some("hello"), Some("RavenPaws72"), Some("Raven")));
        assert_eq!((m["user_id"].as_i64(), m["mine"].as_bool(), m["kind"].as_str()), (Some(OTHER), Some(false), Some("received")));
        assert_eq!((m["channel"].as_str(), m["status"].as_str()), (Some("RBXGeneral"), Some("Success")));
        assert!((m["time"].as_f64().unwrap() - 1764950000.123).abs() < 1e-3);
        for key in ["prefix", "message_id", "place_id", "job_id"] {
            assert!(m.get(key).is_some(), "{key}");
        }
        assert_eq!((messages[1]["mine"].as_bool(), messages[1]["kind"].as_str()), (Some(true), Some("sent")));
        // The log keeps them all (early included); `since` and `limit` cut it.
        let log = call(&lua, &ctx, "log", json!({"limit": 2})).unwrap();
        assert_eq!(log["messages"].as_array().unwrap().len(), 2);
        let since = call(&lua, &ctx, "log", json!({"since": 4e9})).unwrap();
        assert_eq!(since["messages"], json!([]));
        reset();
        assert!(!pending());
    }
}
