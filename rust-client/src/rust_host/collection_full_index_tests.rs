//! Batches that touch hundreds of instances, as streaming sends them, plan
//! the same notifications as a full recomputation of membership, whether
//! their subtree queries walk the batch or read the index of every tagged
//! instance by ancestor (`build_full`).
use super::*;
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

#[test]
fn large_batches_plan_the_same_notifications_as_a_full_recomputation() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = |bound: usize| -> usize {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % bound as u64) as usize
    };
    let tag_names = ["a", "b", "c"];
    for round in 0..40 {
        let mut nodes = vec![
            json!({"id":"game","class_name":"DataModel","name":"game"}),
            json!({"id":"collection","class_name":"CollectionService","name":"CollectionService","parent":"game"}),
        ];
        let count = 20 + next(40);
        for index in 0..count {
            let parent = if index == 0 || next(5) == 0 { "game".to_owned() } else { format!("n{}", next(index)) };
            let mut node = json!({"id":format!("n{index}"),"class_name":"Folder","name":"n","parent":parent});
            if next(2) == 0 {
                node["collection_tags_known"] = json!(true);
                node["collection_tags"] = json!([tag_names[next(3)]]);
            }
            nodes.push(node);
        }
        let ctx = Rc::new(RefCell::new(
            world::World::from_snapshot(
                &json!({"version":1,"sequence":0,"nodes":nodes,"services":{"CollectionService":"collection"}}),
                None,
            )
            .unwrap(),
        ));
        let mut ids: Vec<String> = (0..count).map(|i| format!("n{i}")).collect();
        let mut actions = Vec::new();
        // As many creates as once sent the next reparent or removal to the full index.
        for i in 0..(256 + next(40)) {
            let id = format!("new{i}");
            let parent = ids[next(ids.len())].clone();
            let tags: Vec<&str> = (0..next(3)).map(|_| tag_names[next(3)]).collect();
            actions.push(json!({"kind":"create","sequence":actions.len() + 1,"node":{"id":id,"class_name":"Folder",
                "name":"n","parent":parent,"collection_tags_known":true,"collection_tags":tags}}));
            ids.push(id);
        }
        for _ in 0..(4 + next(20)) {
            let sequence = actions.len() + 1;
            let target = ids[next(ids.len())].clone();
            let parent = match next(6) {
                0 => json!(null),
                1 => json!({"$ref":"game"}),
                _ => json!({"$ref": ids[next(ids.len())].clone()}),
            };
            let tags: Vec<&str> = (0..next(3)).map(|_| tag_names[next(3)]).collect();
            actions.push(match next(4) {
                0 => json!({"kind":"set","sequence":sequence,"id":target,"fields":{"Parent":parent}}),
                1 => json!({"kind":"destroy","sequence":sequence,"id":target}),
                2 => json!({"kind":"remove","sequence":sequence,"ids":[target, ids[next(ids.len())].clone()]}),
                _ => json!({"kind":"set_tags","sequence":sequence,"id":target,"tags":tags}),
            });
        }
        let expected = tests::reference_prepare(&ctx, &actions, Some(0)).0;
        let actual = prepare(&ctx, &actions, Some(0)).0;
        assert_eq!(actual, expected, "round {round}");
        FULL_INDEX.with(|full| full.set(true));
        let full = prepare(&ctx, &actions, Some(0)).0;
        FULL_INDEX.with(|full| full.set(false));
        assert_eq!(full, expected, "round {round}, full index");
    }
}
