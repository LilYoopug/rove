//! `class_ids_any` reads its members from the class index and orders them by
//! table slot: the result must be exactly what a walk over every record gives,
//! through inserts, removals, replacements, growth and shrinking.
use super::*;

fn node(id: &str, class: &str) -> Node {
    Node {
        id: id.into(),
        class_name: class.into(),
        name: id.into(),
        parent: Some("ws".into()),
        destroyed: false,
        parent_locked: false,
        server_owned: false,
        received_creation_complete: false,
        attributes_known: true,
        collection_tags_known: true,
        projected: None,
        data: None,
    }
}

fn walked(map: &NodeMap, classes: &[&str]) -> Vec<String> {
    map.matching_class_ids(|class| classes.contains(&class)).map(str::to_owned).collect()
}

const CLASSES: [&str; 5] = ["Part", "Player", "Actor", "Folder", "Model"];

fn check(map: &NodeMap) {
    for queries in [
        &["Player"][..],
        &["Actor"],
        &["Part"],
        &["Player", "Model"],
        &["Model", "Player"],
        &["Folder", "Folder"],
        &["Sound"],
        &["Actor", "Part", "Player"],
    ] {
        assert_eq!(map.class_ids_any(queries), walked(map, queries), "{queries:?}");
    }
}

#[test]
fn class_ids_follow_table_order_through_growth_removal_and_replacement() {
    let mut map = NodeMap::default();
    check(&map);
    // Grow through several resizes, querying in between so the class index
    // and the member lists are live while the table moves.
    for i in 0..3000 {
        let id = format!("n{i}");
        map.insert(id.clone(), node(&id, CLASSES[(i * 7 + i / 3) % CLASSES.len()]));
        if i % 97 == 0 {
            check(&map);
        }
    }
    check(&map);
    // Destroyed records keep their class: they are still listed.
    for i in (0..3000).step_by(5) {
        map.get_mut(&format!("n{i}")).unwrap().destroyed = true;
    }
    check(&map);
    // Removal (and the shrinking it triggers) drops members; replacing a record
    // with another class moves it between classes.
    for i in (0..3000).filter(|i| i % 3 != 0) {
        map.remove(&format!("n{i}"));
        if i % 101 == 0 {
            check(&map);
        }
    }
    check(&map);
    for i in (0..3000).step_by(9) {
        let id = format!("n{i}");
        map.insert(id.clone(), node(&id, "Actor"));
    }
    check(&map);
    let destroyed = map.destroyed_ids();
    map.forget_destroyed(&destroyed);
    check(&map);
    for i in 3000..3400 {
        let id = format!("n{i}");
        map.insert(id.clone(), node(&id, "Player"));
    }
    check(&map);
}

#[test]
fn class_ids_of_a_fork_follow_its_own_table() {
    let mut map = NodeMap::default();
    for i in 0..500 {
        let id = format!("p{i}");
        map.insert(id.clone(), node(&id, CLASSES[i % CLASSES.len()]));
    }
    check(&map);
    let mut fork = map.clone();
    check(&fork);
    for i in 0..200 {
        fork.remove(&format!("p{i}"));
    }
    for i in 500..900 {
        let id = format!("p{i}");
        fork.insert(id.clone(), node(&id, "Player"));
    }
    check(&fork);
    check(&map);
}
