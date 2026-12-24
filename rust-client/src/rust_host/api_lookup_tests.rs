//! Property reads look the API dump up through a hash index of its classes
//! and a memo of enum types down the class chain (a whole-number property
//! read asked the dump once per ancestor). Both must answer exactly what the
//! searches they replace answered.
use super::{enums, world};

#[test]
fn the_class_index_finds_the_rows_the_search_found() {
    let classes = enums::check_class_index().unwrap();
    assert!(classes > 500, "{classes} classes");
}

#[test]
fn remembered_chain_enums_match_the_walk() {
    let cases = [
        ("Part", "Material"), ("Part", "Transparency"), ("Part", "Shape"), ("MeshPart", "Material"),
        ("Humanoid", "RigType"), ("UIListLayout", "SortOrder"), ("Frame", "Visible"), ("TextLabel", "Font"),
        ("NotAClass", "Material"), ("Part", "NotAProperty"), ("Workspace", "StreamingEnabled"),
        ("Model", "LevelOfDetail"), ("ImageLabel", "ScaleType"), ("Sound", "RollOffMode"), ("", ""),
        ("AvatarCollisionRules", "TouchAndQueryDetectionMode"),
    ];
    for round in 0..3 {
        for (class, key) in cases {
            let walked = world::class_chain(class).iter().find_map(|current| enums::property_enum_ref(current, key));
            assert_eq!(world::chain_property_enum_ref(class, key), walked, "{class}.{key} (round {round})");
        }
    }
    assert_eq!(world::chain_property_enum_ref("Part", "Material"), Some("Material"));
    assert_eq!(world::chain_property_enum_ref("Part", "Transparency"), None);
    let long = "x".repeat(300);
    assert_eq!(world::chain_property_enum_ref(&long, "Material"), None);
    assert_eq!(world::chain_property_enum_ref("Part", &long), None);
}

#[test]
fn remembered_defaults_and_replication_rules_match_fresh_answers() {
    let pairs = world::check_pair_memos().unwrap();
    assert!(pairs > 1000, "{pairs} name pairs");
}

#[test]
fn service_name_outcomes_match_a_search_of_the_lists() {
    let names = world::check_client_service_lookup().unwrap();
    assert!(names > 100, "{names} names");
}

#[test]
fn remembered_font_lineage_matches_the_walk() {
    use super::reflection::{derives_font, lineage_derives_font};
    for round in 0..2 {
        for class in ["TextLabel", "TextButton", "TextBox", "Frame", "Part", "TextChatMessageProperties",
            "BubbleChatConfiguration", "NotAClass", "", "ScreenGui", "BillboardGui"] {
            assert_eq!(derives_font(class), lineage_derives_font(class), "{class} (round {round})");
        }
    }
    assert!(derives_font("TextLabel"));
    assert!(!derives_font("Part"));
}
