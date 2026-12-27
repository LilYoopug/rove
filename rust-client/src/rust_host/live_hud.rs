//! Native `live_hud_<verb>` requests (see live.rs) for the 3D view's play
//! mode (rust-client live_ops/hud.rs): what the real client's CoreGui draws
//! over the game that the UI frame (ui_render) doesn't carry, so the page can
//! draw it the way Roblox does.
//!
//! - `state {}` -> `{slots, more, equipped, backpack_enabled, chat_enabled,
//!   bubble_chat, chat_version}`:
//!   - `slots`: the Backpack CoreScript's hotbar, `[{index, id, name, icon,
//!     tip, equipped}]` for the filled slots among 1..10 (`index` 1-10; the
//!     key is One..Nine, Zero for 10), in the order the ToolButton hotkeys
//!     equip them (services.rs `live_core_hotbar`). `icon` is the tool's
//!     TextureId ("" without one), `tip` its ToolTip.
//!   - `more`: tools past slot 10 (the real client keeps them in its
//!     inventory, out of the hotbar).
//!   - `equipped`: the id of the tool the character holds, or null.
//!   - `backpack_enabled`, `chat_enabled`: StarterGui:GetCoreGuiEnabled for
//!     Backpack and Chat (a game that hides its hotbar hides it here too).
//!   - `bubble_chat`: whether the game shows chat bubbles over heads:
//!     TextChatService's BubbleChatConfiguration.Enabled (on unless a game
//!     turns it off), or the legacy chat's Chat.BubbleChatEnabled (off unless
//!     a game turns it on).
//!
//! It only reads the world (refreshing the hotbar's slots as a key press
//! would); nothing is sent to Roblox.
use super::world::{self, WorldRef};
use mlua::Lua;
use serde_json::{json, Value as Json};

/// Slots the desktop hotbar shows (keys One..Nine, Zero).
pub const HOTBAR_SLOTS: usize = 10;
/// A tool's name or tip is cut to this many characters.
const TEXT_LIMIT: usize = 100;

pub fn request(lua: &Lua, world: &WorldRef, verb: &str, command: &Json) -> Result<Json, String> {
    let _ = command;
    let data = match verb {
        "state" => state(lua, world),
        _ => return Err(format!("unsupported live request: hud_{verb}")),
    };
    Ok(json!({"ok": true, "values": [], "data": data}))
}

fn text(ctx: &WorldRef, id: &str, key: &str) -> String {
    world::get_property(ctx, id, key)
        .ok()
        .and_then(|v| v.as_str().map(|s| s.chars().take(TEXT_LIMIT).collect()))
        .unwrap_or_default()
}

fn enum_value(value: &Json) -> Option<i64> {
    value.as_i64().or_else(|| value.pointer("/$enum/value").and_then(Json::as_i64))
}

/// Whether the game shows chat bubbles, and which chat it runs.
fn bubbles(ctx: &WorldRef) -> (bool, &'static str) {
    let service = ctx.borrow().services.get("TextChatService").cloned();
    let legacy = service
        .as_deref()
        .and_then(|id| world::stored_property(ctx, id, "ChatVersion"))
        .and_then(|v| enum_value(&v))
        == Some(0);
    if legacy {
        let chat = ctx.borrow().services.get("Chat").cloned();
        let on = chat.as_deref().and_then(|id| world::stored_property(ctx, id, "BubbleChatEnabled")) == Some(json!(true));
        return (on, "LegacyChatService");
    }
    let config = service.as_deref().and_then(|id| ctx.borrow().first_child_of_class(id, "BubbleChatConfiguration"));
    let off = config.as_deref().and_then(|id| world::stored_property(ctx, id, "Enabled")) == Some(json!(false));
    (!off, "TextChatService")
}

fn state(lua: &Lua, ctx: &WorldRef) -> Json {
    let backpack_enabled = super::services::live_core_gui_enabled(lua, ctx, "Backpack");
    let chat_enabled = super::services::live_core_gui_enabled(lua, ctx, "Chat");
    let (bubble_chat, chat_version) = bubbles(ctx);
    let (hotbar, character) = super::services::live_core_hotbar(lua, ctx).unwrap_or_default();
    let mut slots = Vec::new();
    let mut equipped = Json::Null;
    for (index, tool) in hotbar.iter().enumerate() {
        let Some(tool) = tool else { continue };
        let held = character.is_some() && ctx.borrow().nodes.live_parent(tool) == character;
        if held {
            equipped = json!(tool);
        }
        if index >= HOTBAR_SLOTS {
            continue;
        }
        slots.push(json!({
            "index": index + 1,
            "id": tool,
            "name": text(ctx, tool, "Name"),
            "icon": text(ctx, tool, "TextureId"),
            "tip": text(ctx, tool, "ToolTip"),
            "equipped": held,
        }));
    }
    let more = hotbar.iter().skip(HOTBAR_SLOTS).filter(|slot| slot.is_some()).count();
    json!({
        "slots": slots,
        "more": more,
        "equipped": equipped,
        "backpack_enabled": backpack_enabled,
        "chat_enabled": chat_enabled,
        "bubble_chat": bubble_chat,
        "chat_version": chat_version,
    })
}
