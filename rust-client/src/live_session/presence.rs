//! AFK mode (`--join-only`): a session that joins and stays in the server
//! with no Luau VM and no received world.
//!
//! A normal session decodes every replication packet into its world store and
//! hands it to the VM; that world (and the VM that mirrors it) is what a
//! client's RAM goes to. A presence-only session keeps the connection exactly
//! as a normal session does (login, channel control, time sync, the signed
//! program challenges, replication markers, ping replies, disconnects and
//! kicks, place-id verification) and keeps none of the world:
//!
//! - instance replication (131) is decoded with the server's own schema, only
//!   to read what the connection needs from it: the server's ping requests
//!   (its keepalive pings ride inside the replication stream once globals
//!   arrive), the initial-world tag the markers wait for (13), the local
//!   Player and whether it has a character, the streaming regions and the
//!   local player's teleports. Its instances, properties and events are
//!   dropped at once; nothing is stored and no world is built;
//! - server physics / instance state (161), other parts' movement (133, 231),
//!   touches (134, 189) and terrain clusters (141) are dropped unread: they
//!   only describe a world this client doesn't keep.
//!
//! Every dropped packet is counted (by id, with its bytes) for the app.
use rove_client_core::replication::{PacketTransaction, ReplicationDecoder};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};

/// Packets that only build the world: dropped (131 after reading it, see the
/// module notes).
pub(crate) fn world_packet(kind: u8) -> bool {
    matches!(kind, 131 | 161 | 133 | 231 | 134 | 189 | 141)
}

/// What a presence-only session counted, shared with the network loop (which
/// publishes it in the telemetry every quarter second).
#[derive(Default)]
pub(crate) struct Counters {
    kept_packets: AtomicU64,
    dropped_packets: AtomicU64,
    dropped_bytes: AtomicU64,
    replication_read: AtomicU64,
    replication_unreadable: AtomicU64,
    pings_answered: AtomicU64,
    dropped_by_id: Mutex<BTreeMap<u8, u64>>,
}

impl Counters {
    pub(crate) fn kept(&self) {
        self.kept_packets.fetch_add(1, Ordering::Relaxed);
    }
    pub(crate) fn dropped(&self, kind: u8, bytes: usize) {
        self.dropped_packets.fetch_add(1, Ordering::Relaxed);
        self.dropped_bytes.fetch_add(bytes as u64, Ordering::Relaxed);
        if let Ok(mut by_id) = self.dropped_by_id.lock() {
            *by_id.entry(kind).or_default() += 1;
        }
    }
    pub(crate) fn read(&self, ok: bool) {
        if ok {
            self.replication_read.fetch_add(1, Ordering::Relaxed);
        } else {
            self.replication_unreadable.fetch_add(1, Ordering::Relaxed);
        }
    }
    pub(crate) fn answered(&self, pings: usize) {
        self.pings_answered.fetch_add(pings as u64, Ordering::Relaxed);
    }
    /// `{kept_packets, dropped_packets, dropped_bytes, by_id, connected_seconds, ...}`:
    /// `by_id` counts the dropped packets by their first byte.
    pub(crate) fn report(&self, connected_seconds: f64) -> Value {
        let by_id: serde_json::Map<String, Value> = self
            .dropped_by_id
            .lock()
            .map(|by_id| by_id.iter().map(|(id, n)| (id.to_string(), json!(n))).collect())
            .unwrap_or_default();
        json!({
            "kept_packets": self.kept_packets.load(Ordering::Relaxed),
            "dropped_packets": self.dropped_packets.load(Ordering::Relaxed),
            "dropped_bytes": self.dropped_bytes.load(Ordering::Relaxed),
            "by_id": by_id,
            "connected_seconds": (connected_seconds * 10.0).round() / 10.0,
            "replication_read": self.replication_read.load(Ordering::Relaxed),
            "replication_unreadable": self.replication_unreadable.load(Ordering::Relaxed),
            "pings_answered": self.pings_answered.load(Ordering::Relaxed),
        })
    }
}

/// The replication stream as a presence-only session reads it.
pub(crate) struct Presence {
    pub(crate) counters: Arc<Counters>,
    decoder: Option<ReplicationDecoder>,
    legacy_pv: bool,
    user_id: u64,
    /// The local Player's instance id (`scope:index`), once replicated.
    pub(crate) local_player: Option<String>,
    /// The local Player's `Character` points at a model (the server spawned it).
    pub(crate) character: bool,
}

impl Presence {
    pub(crate) fn new(user_id: u64, counters: Arc<Counters>) -> Self {
        Self { counters, decoder: None, legacy_pv: false, user_id, local_player: None, character: false }
    }

    #[cfg(test)]
    pub(crate) fn with_schema(user_id: u64, schema: rove_client_core::schema::Schema) -> Self {
        let mut presence = Self::new(user_id, Arc::default());
        let mut decoder = ReplicationDecoder::new(schema);
        decoder.set_adaptive_pv(true);
        presence.decoder = Some(decoder);
        presence
    }

    /// The client scope the server's globals gave this client.
    pub(crate) fn scope(&self) -> Option<u64> {
        self.decoder.as_ref().and_then(ReplicationDecoder::client_scope)
    }

    pub(crate) fn schema(&self) -> Option<&rove_client_core::schema::Schema> {
        self.decoder.as_ref().map(|decoder| &decoder.schema)
    }

    /// The server's protocol settings (147) chose the legacy or the adaptive
    /// PV encoding; replication packets decode with the same one.
    pub(crate) fn set_legacy_pv(&mut self, legacy: bool) {
        self.legacy_pv = legacy;
        if let Some(decoder) = self.decoder.as_mut() {
            decoder.set_adaptive_pv(!legacy);
        }
    }

    /// The network schema (151): kept, as a normal session keeps it, to read
    /// the replication stream.
    pub(crate) fn install_schema(&mut self, payload: &[u8]) -> Result<(), &'static str> {
        if self.decoder.is_some() {
            return Err("schema-already-installed");
        }
        let schema = rove_client_core::schema::parse_schema(payload).map_err(|_| "schema-rejected")?;
        let mut decoder = ReplicationDecoder::new(schema);
        decoder.set_adaptive_pv(!self.legacy_pv);
        self.decoder = Some(decoder);
        Ok(())
    }

    /// The globals (129): this client's scope. Their top-level services are
    /// not kept.
    pub(crate) fn globals(&mut self, payload: &[u8]) -> Result<(), &'static str> {
        let decoder = self.decoder.as_mut().ok_or("globals-before-schema")?;
        let globals = decoder.globals(payload).map_err(|_| "globals-rejected")?;
        decoder.commit_globals(&globals).map_err(|_| "globals-rejected")
    }

    /// Read one replication packet (131) for what the connection needs and
    /// forget its world content. The decoder's own state (sequence, shared
    /// strings) advances as in a normal session, so later packets read the
    /// same way.
    pub(crate) fn read(&mut self, payload: &[u8]) -> Result<PacketTransaction, &'static str> {
        let decoder = self.decoder.as_mut().ok_or("replication-before-schema")?;
        if decoder.client_scope().is_none() {
            return Err("replication-before-globals");
        }
        let transaction = decoder.packet(payload).map_err(|_| "replication-unreadable")?;
        decoder.commit(&transaction).map_err(|_| "replication-unreadable")?;
        self.observe_players(&transaction.world_delta);
        Ok(transaction)
    }

    /// The local Player (the one whose UserId is this account's) and whether
    /// its Character is set, from the packet's creates and property changes.
    fn observe_players(&mut self, delta: &Value) {
        let Some(actions) = delta.get("actions").and_then(Value::as_array) else { return };
        for action in actions {
            let Some(id) = action.get("id").and_then(Value::as_str) else { continue };
            match action.get("kind").and_then(Value::as_str) {
                Some("create") if action["node"]["class_name"] == "Player" => {
                    let properties = &action["node"]["properties"];
                    if json_u64(&properties["UserId"]) == Some(self.user_id) {
                        self.local_player = Some(id.to_owned());
                        self.character = character_set(&properties["Character"]);
                    }
                }
                Some("set") if self.local_player.as_deref() == Some(id) => {
                    if let Some(character) = action["fields"].get("Character") {
                        self.character = character_set(character);
                    }
                }
                Some("remove") if self.local_player.as_deref() == Some(id) => {
                    self.local_player = None;
                    self.character = false;
                }
                _ => {}
            }
        }
    }

    /// Player.GameplayPaused's property id (what the streaming resume sets).
    pub(crate) fn pause_property(&self) -> Option<u16> {
        let schema = self.schema()?;
        let player = schema.classes.iter().find(|class| class.name == "Player")?;
        schema
            .properties
            .iter()
            .find(|property| property.name == "GameplayPaused" && player.properties.contains(&property.id))
            .and_then(|property| u16::try_from(property.id).ok())
    }
}

fn character_set(value: &Value) -> bool {
    value.get("$ref").and_then(Value::as_str).is_some_and(|id| !id.is_empty())
}

fn json_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_f64().filter(|n| n.fract() == 0.0 && *n >= 0.0).map(|n| n as u64))
        .or_else(|| value.get("$int64").and_then(json_u64))
        .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rove_client_core::schema::{ClassDesc, PropertyDesc, Schema};

    fn player_schema() -> Schema {
        let property = |id: usize, name: &str, type_id: u8| PropertyDesc {
            id, class: 0, name: name.into(), type_id, enum_id: None, lr_type: None,
        };
        Schema {
            version: 3,
            flags: 0,
            enums: vec![],
            classes: vec![ClassDesc {
                id: 0, name: "Player".into(), properties: vec![0, 1, 2], events: vec![], isr_properties: vec![], unknown_u16: 0,
            }],
            properties: vec![property(0, "UserId", 13), property(1, "Character", 21), property(2, "GameplayPaused", 9)],
            events: vec![],
            strings: vec![],
            names: vec![],
            lr_types: vec![],
            parent_property_id: 3,
            decoded_bytes: 0,
        }
    }

    #[test]
    fn the_local_player_and_its_character_come_from_creates_and_changes() {
        let mut presence = Presence::with_schema(42, player_schema());
        let create = |id: &str, user: Value, character: Value| json!({"actions": [
            {"kind": "create", "id": id, "node": {"class_name": "Player", "properties": {"UserId": user, "Character": character}}}]});
        // Another player's creation changes nothing.
        presence.observe_players(&create("1:5", json!(7), Value::Null));
        assert_eq!(presence.local_player, None);
        // Ours, by user id (int64 in either encoding), before its character.
        presence.observe_players(&create("1:6", json!({"$int64": 42}), Value::Null));
        assert_eq!((presence.local_player.as_deref(), presence.character), (Some("1:6"), false));
        presence.observe_players(&json!({"actions": [{"kind": "set", "id": "1:5", "fields": {"Character": {"$ref": "1:9"}}}]}));
        assert!(!presence.character);
        presence.observe_players(&json!({"actions": [{"kind": "set", "id": "1:6", "fields": {"Character": {"$ref": "1:8"}}}]}));
        assert!(presence.character);
        presence.observe_players(&json!({"actions": [{"kind": "set", "id": "1:6", "fields": {"Character": null}}]}));
        assert!(!presence.character);
        presence.observe_players(&json!({"actions": [{"kind": "remove", "id": "1:6"}]}));
        assert_eq!(presence.local_player, None);
        assert_eq!(presence.pause_property(), Some(2));
    }

    #[test]
    fn counters_report_drops_by_id_and_round_the_time() {
        let counters = Counters::default();
        counters.kept();
        counters.dropped(131, 100);
        counters.dropped(131, 50);
        counters.dropped(161, 7);
        counters.read(true);
        counters.read(false);
        counters.answered(2);
        assert_eq!(counters.report(12.345), json!({
            "kept_packets": 1, "dropped_packets": 3, "dropped_bytes": 157, "by_id": {"131": 2, "161": 1},
            "connected_seconds": 12.3, "replication_read": 1, "replication_unreadable": 1, "pings_answered": 2,
        }));
        assert!(world_packet(131) && world_packet(141) && !world_packet(132) && !world_packet(129) && !world_packet(152));
    }
}
