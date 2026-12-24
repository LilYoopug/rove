//! Render figures describe the last drawn frame: parts added during a frame
//! show in the next frame's figures, not in later reads of the same one.
use super::*;
use crate::rust_host::{signals, world::World};
use serde_json::json;

#[test]
fn render_figures_count_the_workspace_once_a_frame() {
    let snapshot = json!({"version":1,"sequence":1,"services":{"Workspace":"ws","Stats":"stats"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
        {"id":"stats","class_name":"Stats","name":"Stats","parent":"game","properties":{}}
    ]});
    let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    world::install(&lua, &ctx).unwrap();
    signals::install(&lua, &ctx).unwrap();
    install(&lua, &ctx).unwrap();
    let triangles = || {
        lua.load("return game:GetService('Stats').SceneTriangleCount").eval::<i64>().unwrap()
    };
    let parts = |count: usize| {
        lua.load(format!("for i = 1, {count} do Instance.new('Part', workspace) end")).exec().unwrap();
    };
    assert_eq!(triangles(), 0, "nothing drawn before the first frame");
    parts(10);
    super::super::frame_phases::finish_frame_for_test(&lua, &ctx, 1. / 60.);
    let first = triangles();
    assert_eq!(first, 2000 + 12 * 10);
    parts(5);
    assert_eq!(triangles(), first, "the same frame's figures");
    assert_eq!(
        lua.load("return game:GetService('Stats').PrimitivesCount").eval::<i64>().unwrap(),
        15,
        "PrimitivesCount follows the world at once"
    );
    super::super::frame_phases::finish_frame_for_test(&lua, &ctx, 1. / 60.);
    assert_eq!(triangles(), 2000 + 12 * 15);
}
