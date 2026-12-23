use super::world::World;
use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
use rove_client_core::{schema::Schema, world::WorldStore};
use serde_json::json;
use std::collections::HashMap;

fn received_world() -> World {
    let mut nodes = vec![
        json!({"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}}),
        json!({"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}}),
        json!({"id":"ms","class_name":"MaterialService","name":"MaterialService","parent":"game","properties":{}}),
        json!({"id":"variant","class_name":"MaterialVariant","name":"Snow","parent":"ms",
            "received_creation_complete":true,"properties":{"StudsPerTile":4.0}}),
    ];
    for i in 0..4 {
        nodes.push(json!({"id":format!("p{i}"),"class_name":"Part","name":format!("P{i}"),"parent":"ws",
            "received_creation_complete":true,
            "properties":{"Size":{"$vector3":[1.0,2.0,i as f64]},"Anchored":true}}));
    }
    let snapshot = json!({"version":1,"sequence":1,"nodes":nodes});
    let schema = Schema {
        version: 3,
        flags: 0,
        enums: vec![],
        classes: vec![],
        properties: vec![],
        events: vec![],
        strings: vec![],
        names: vec![],
        lr_types: vec![],
        parent_property_id: 0,
        decoded_bytes: 0,
    };
    let projection = ProjectionContext::new(&schema, HashMap::new()).unwrap();
    let store = WorldStore::from_snapshot(&snapshot).unwrap();
    let view = SharedWorldView::projected(store.view(), projection);
    World::from_snapshot(&snapshot, Some(&view)).unwrap()
}

#[test]
fn compacting_read_wrappers_is_not_logged_as_a_change() {
    let mut w = received_world();
    let ids = ["variant", "p0", "p1", "p2", "p3"];
    // Reads expand the received records into cached wrappers.
    for id in ids {
        assert!(w.nodes.get(id).is_some());
    }
    let cursor = w.nodes.sync_cursor();
    let _ = w.nodes.take_changes();
    let epoch = w.nodes.epoch();
    let compacted = w.nodes.compact_wrappers(usize::MAX);
    assert!(compacted >= ids.len(), "compacted {compacted}");
    // Nothing a reader of the logs can see changed.
    assert_eq!(w.nodes.epoch(), epoch);
    let mut seen = Vec::new();
    assert!(w.nodes.changes_since(cursor, |id| seen.push(id.to_owned())));
    assert!(w.nodes.physics_changes_with_motion_since(cursor, |id, _, _| seen.push(id.to_owned())));
    assert!(seen.is_empty(), "{seen:?}");
    let changes = w.nodes.take_changes().expect("the raycast log did not overflow");
    assert_eq!(changes.iter().count(), 0);
    // Reads still answer the same, and a real edit is still logged.
    assert_eq!(w.nodes.get("variant").map(|n| n.name.clone()), Some("Snow".into()));
    w.nodes.get_mut("variant").unwrap().local_overrides.insert("StudsPerTile".into(), json!(8.0));
    assert_ne!(w.nodes.epoch(), epoch);
    let mut edited = Vec::new();
    assert!(w.nodes.physics_changes_with_motion_since(cursor, |id, _, _| edited.push(id.to_owned())));
    assert_eq!(edited, ["variant"]);
}
