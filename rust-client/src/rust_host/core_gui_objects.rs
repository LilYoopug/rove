//! The objects a Roblox client's own scripts put in CoreGui when an experience starts.
//!
//! Only an executor's scripts can read CoreGui (a game script gets nil and a warning, see
//! `world::get_service_member`), and they do: Infinite Yield's `noprompts` writes
//! `CoreGui.PurchasePromptApp.Enabled`, its `antigameplaypaused` destroys
//! `CoreGui.RobloxGui["CoreScripts/NetworkPause"]`, and rejoin scripts wait on
//! `CoreGui.RobloxPromptGui.promptOverlay` for the kick dialog.
//!
//! Every row below is what the client's CoreScripts create on a desktop client that is not in
//! VR with no feature flag or engine feature deciding it (the two exceptions say so), with
//! the class, name and properties their code writes.
//! Source: the CoreScripts the real client runs, which it holds as Luau bytecode, decompiled:
//! the copy in its package (`InExperience.rbxm`, June 2026) and the patch it downloaded on
//! 8 December 2026 (version 18330). The two agree on every row but the one noted. The script
//! or module is named on each row. The engine itself makes `RobloxGui` and loads its
//! `Modules` (see `core_scripts`).
//!
//! Left out, because their code does not settle them:
//! - what React renders inside these objects (the purchase prompt's containers, the chat
//!   window's layout, the top bar): the instance names come from the renderer's keys;
//! - `PlayerList`, which the client unmounts and mounts again with the PlayerList CoreGui
//!   type and the top bar (`PlayerListController:_updateMounted`);
//! - the CoreScripts StarterScript adds only behind an engine feature or a flag
//!   (`CoreScripts/ProximityPrompt`, `CoreScripts/PlayerBillboards`, ...), and the ones it
//!   parents to `script.Parent`;
//! - objects made on first use (`DevConsoleMaster`, `RobloxVoiceChatPromptGui`, ...).

use serde_json::{json, Value as Json};

#[derive(Clone, Copy)]
pub(super) enum Parent {
    CoreGui,
    RobloxGui,
    /// A row above, by name, directly under CoreGui.
    TopLevel(&'static str),
}

#[derive(Clone, Copy)]
pub(super) enum Prop {
    Bool(bool),
    Int(i64),
    Number(f64),
    /// Enum type, item name, item value.
    Enum(&'static str, &'static str, i64),
    /// X scale, X offset, Y scale, Y offset.
    UDim2(f64, i32, f64, i32),
    Color3(f64, f64, f64),
}

impl Prop {
    pub(super) fn json(self) -> Json {
        match self {
            Prop::Bool(value) => json!(value),
            Prop::Int(value) => json!(value),
            Prop::Number(value) => json!(value),
            Prop::Enum(kind, name, value) => json!({"$enum":{"type":kind,"name":name,"value":value}}),
            Prop::UDim2(xs, xo, ys, yo) => json!({"$udim2":[{"$udim":[xs,xo]},{"$udim":[ys,yo]}]}),
            Prop::Color3(r, g, b) => json!({"$color3":[r,g,b]}),
        }
    }
}

pub(super) struct Object {
    pub parent: Parent,
    pub class: &'static str,
    pub name: &'static str,
    /// In the order the CoreScript writes them.
    pub properties: &'static [(&'static str, Prop)],
}

/// The layer Rove's own display leaves out (`World::engine_dialog_layer`).
pub(super) const DIALOG_LAYER: &str = "RobloxPromptGui";

const SIBLING: Prop = Prop::Enum("ZIndexBehavior", "Sibling", 1);

const fn core_script(name: &'static str) -> Object {
    Object { parent: Parent::RobloxGui, class: "CoreScript", name, properties: &[] }
}

/// In the order StarterScript reaches them. The order the real client's coroutines finish
/// in, and with it the order of `CoreGui:GetChildren()`, is not settled by the source.
pub(super) const OBJECTS: &[Object] = &[
    // StarterScript: `ScriptContext:AddCoreScriptLocal(name, RobloxGui)` makes a CoreScript
    // of that name under RobloxGui. These are the calls no flag or engine feature guards.
    core_script("CoreScripts/CoreScriptErrorReporter"),
    // StarterScript: `Instance.new("Folder")`, Name "Sounds", Parent RobloxGui.
    Object { parent: Parent::RobloxGui, class: "Folder", name: "Sounds", properties: &[] },
    core_script("CoreScripts/NotificationScript2"),
    // Modules.TopBar: `Roact.createElement("Folder", { Name = "TopBarApp" }, ...)` mounted
    // under CoreGui (the mount key "TopBar" gives way to the Name property).
    Object { parent: Parent::CoreGui, class: "Folder", name: "TopBarApp", properties: &[] },
    core_script("CoreScripts/MainBotChatScript2"),
    core_script("CoreScripts/ScreenTimeInGame"),
    core_script("CoreScripts/PerformanceStatsManagerScript"),
    core_script("CoreScripts/PlayerRagdoll"),
    // CorePackages PurchasePrompt, `mountPurchasePrompt`: a ScreenGui with
    // `{ AutoLocalize = false, IgnoreGuiInset = true }` and `DisplayOrder = 10`, mounted as
    // "PurchasePromptApp". (The June copy sets the DisplayOrder under
    // FFlagPurchasePromptElevateDisplayOrder, which Roblox's client settings turn on; the
    // December one sets it always, and 14 instead for users in the side-sheet experiment.)
    Object {
        parent: Parent::CoreGui,
        class: "ScreenGui",
        name: "PurchasePromptApp",
        properties: &[
            ("AutoLocalize", Prop::Bool(false)),
            ("IgnoreGuiInset", Prop::Bool(true)),
            ("DisplayOrder", Prop::Int(10)),
        ],
    },
    core_script("CoreScripts/BlockPlayerPrompt"),
    core_script("CoreScripts/FriendPlayerPrompt"),
    core_script("CoreScripts/AvatarContextMenu"),
    // Modules.Captures.CapturesApp: four ScreenGuis, DisplayOrders from
    // CapturesInExperience.Constants (carousel 7, overlay 5, creation flow 8).
    Object {
        parent: Parent::CoreGui,
        class: "ScreenGui",
        name: "ScreenshotsCarousel",
        properties: &[
            ("DisplayOrder", Prop::Int(7)),
            ("ResetOnSpawn", Prop::Bool(false)),
            ("ScreenInsets", Prop::Enum("ScreenInsets", "DeviceSafeInsets", 1)),
            ("ZIndexBehavior", SIBLING),
        ],
    },
    Object {
        parent: Parent::CoreGui,
        class: "ScreenGui",
        name: "CaptureManager",
        properties: &[("DisplayOrder", Prop::Int(7)), ("ResetOnSpawn", Prop::Bool(false)), ("ZIndexBehavior", SIBLING)],
    },
    Object {
        parent: Parent::CoreGui,
        class: "ScreenGui",
        name: "CaptureOverlay",
        properties: &[("DisplayOrder", Prop::Int(5)), ("ResetOnSpawn", Prop::Bool(false)), ("ZIndexBehavior", SIBLING)],
    },
    Object {
        parent: Parent::CoreGui,
        class: "ScreenGui",
        name: "MomentsCreationFlow",
        properties: &[
            ("DisplayOrder", Prop::Int(8)),
            ("ResetOnSpawn", Prop::Bool(false)),
            ("ScreenInsets", Prop::Enum("ScreenInsets", "None", 0)),
            ("ZIndexBehavior", SIBLING),
        ],
    },
    // Modules.AvatarEditorPrompts: `Roact.createElement("Folder", { Name = "AvatarEditorPromptsApp" }, ...)`.
    Object { parent: Parent::CoreGui, class: "Folder", name: "AvatarEditorPromptsApp", properties: &[] },
    core_script("CoreScripts/VehicleHud"),
    core_script("CoreScripts/InviteToGamePrompt"),
    core_script("CoreScripts/InspectAndBuy"),
    core_script("CoreScripts/NetworkPause"),
    // CoreScripts/NetworkPause: the gameplay-paused notice's ScreenGui.
    Object {
        parent: Parent::CoreGui,
        class: "ScreenGui",
        name: "RobloxNetworkPauseNotification",
        properties: &[
            ("OnTopOfCoreBlur", Prop::Bool(true)),
            ("DisplayOrder", Prop::Int(8)),
            ("IgnoreGuiInset", Prop::Bool(false)),
            ("AutoLocalize", Prop::Bool(false)),
        ],
    },
    core_script("CoreScripts/MicrophoneDevicePermissionsLoggingInitializer"),
    // Added unless FFlagDebugDisableExperienceChatMain, a debug switch Roblox's client
    // settings do not set.
    core_script("CoreScripts/ExperienceChatMain"),
    // CoreScripts/ExperienceChatMain (outside VR): the chat window's ScreenGui.
    Object {
        parent: Parent::CoreGui,
        class: "ScreenGui",
        name: "ExperienceChat",
        properties: &[("ResetOnSpawn", Prop::Bool(false)), ("DisplayOrder", Prop::Int(-1)), ("ZIndexBehavior", SIBLING)],
    },
    core_script("CoreScripts/PortalTeleportGUI"),
    // CoreScripts/PortalTeleportGUI: the teleport transition, off until a teleport starts.
    Object {
        parent: Parent::CoreGui,
        class: "ScreenGui",
        name: "TeleportEffectGui",
        properties: &[
            ("IgnoreGuiInset", Prop::Bool(true)),
            ("Enabled", Prop::Bool(false)),
            ("DisplayOrder", Prop::Int(7)),
            ("ZIndexBehavior", SIBLING),
        ],
    },
    // CoreScripts/GameInviteModalGUI -> GameInvite.renderCoreScriptGameInviteModalContainer.
    Object { parent: Parent::CoreGui, class: "Folder", name: "GameInvite", properties: &[] },
    core_script("CoreScripts/BulkPurchaseApp"),
    // CoreScripts/BulkPurchaseApp -> BulkPurchaseApp.renderBulkPurchaseApp.
    Object { parent: Parent::CoreGui, class: "Folder", name: "BulkPurchaseApp", properties: &[] },
    core_script("CoreScripts/CoreGuiEnableAnalytics"),
    // The Connection CoreScript (no CoreScript adds it: the engine starts it by name, like
    // StarterScript): the ScreenGui the "Disconnected" dialog is shown in, and the overlay
    // that holds it. The overlay starts 36 px above the screen and is then set to the top
    // bar's height, 58 px on a desktop client (`Modules.TopBar.Constants.TopBarHeight` at UI
    // scale 1).
    Object {
        parent: Parent::CoreGui,
        class: "ScreenGui",
        name: "RobloxPromptGui",
        properties: &[
            ("OnTopOfCoreBlur", Prop::Bool(true)),
            ("DisplayOrder", Prop::Int(9)),
            ("AutoLocalize", Prop::Bool(false)),
        ],
    },
    Object {
        parent: Parent::TopLevel("RobloxPromptGui"),
        class: "Frame",
        name: "promptOverlay",
        properties: &[
            ("BackgroundColor3", Prop::Color3(0.0, 0.0, 0.0)),
            ("BackgroundTransparency", Prop::Number(1.0)),
            ("Size", Prop::UDim2(1.0, 0, 1.0, 58)),
            ("Position", Prop::UDim2(0.0, 0, 0.0, -58)),
            ("Active", Prop::Bool(false)),
        ],
    },
];

#[cfg(test)]
#[path = "core_gui_objects_tests.rs"]
mod tests;
