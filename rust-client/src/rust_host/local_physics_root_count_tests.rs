//! `count_in_world_root` keeps each ancestor's answer; it must count exactly
//! the parts `in_world_root` accepts, in any order of the parts.
use super::*;

fn parts(w: &world::World) -> Vec<&str> {
    w.nodes.matching_class_ids(|cls| crate::engine_classes::static_class_is_a(cls, "BasePart")).collect()
}

fn agree(ctx: &world::WorldRef, roots: &[&str]) {
    let w = ctx.borrow();
    let mut ids = parts(&w);
    for root in roots {
        let expected = ids.iter().filter(|id| in_world_root(&w, id, root)).count();
        assert!(expected > 0 && expected < ids.len(), "{root}: {expected} of {}", ids.len());
        assert_eq!(count_in_world_root(&w, ids.iter().copied(), root), expected, "{root}");
        ids.reverse();
        assert_eq!(count_in_world_root(&w, ids.iter().copied(), root), expected, "{root} reversed");
        ids.sort_unstable();
        assert_eq!(count_in_world_root(&w, ids.iter().copied(), root), expected, "{root} sorted");
    }
}

#[test]
fn shared_ancestors_count_like_single_walks() {
    let (lua, ctx, _sched) = super::tests::setup_world(vec![]);
    lua.load(r#"
        local function chain(parent, depth)
            for _ = 1, depth do
                local m = Instance.new("Model")
                m.Parent = parent
                parent = m
            end
            return parent
        end
        deep = chain(workspace, 12)
        for i = 1, 40 do Instance.new("Part", deep) end
        nested = Instance.new("WorldModel", chain(workspace, 3))
        for i = 1, 7 do Instance.new("Part", chain(nested, i % 3)) end
        loose = Instance.new("Model")
        for i = 1, 5 do Instance.new("Part", chain(loose, 2)) end
        stored = Instance.new("Folder", game)
        for i = 1, 4 do Instance.new("WedgePart", stored) end
        doomed = chain(workspace, 4)
        for i = 1, 6 do Instance.new("Part", doomed) end
        mixed = Instance.new("Folder", workspace)
        for i = 1, 9 do Instance.new(i % 2 == 0 and "Part" or "TrussPart", chain(mixed, i % 4)) end
        -- A part directly under each kind of parent, and the WorldModel's own part.
        Instance.new("Part", workspace)
        Instance.new("Part", nested)
    "#).exec().unwrap();
    let nested = ctx.borrow().nodes.class_ids("WorldModel").into_iter().next().unwrap();
    agree(&ctx, &["ws", &nested]);
    // Destroyed and removed branches, and the nested world taken out.
    lua.load(r#"
        doomed.Parent.Parent:Destroy()
        mixed:GetChildren()[1].Parent = nil
        nested.Parent = stored
    "#).exec().unwrap();
    agree(&ctx, &["ws", &nested]);
    lua.load("nested.Parent = workspace; loose.Parent = nested").exec().unwrap();
    agree(&ctx, &["ws", &nested]);
    // primitive_count uses it for the Workspace.
    let expected = {
        let w = ctx.borrow();
        parts(&w).into_iter().filter(|id| in_world_root(&w, id, "ws")).count() as i64
    };
    assert_eq!(primitive_count(&lua, &ctx, "ws"), expected);
}
