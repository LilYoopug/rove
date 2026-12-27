//! The UI preview's 3D part rows, kept between renders.
//!
//! A part's row reads only the part itself, its children and (for the local
//! character) its model and the model's children. Every write to a node is
//! named in the node map's sync log, so a row is rebuilt only when one of the
//! nodes it read, or the parent of a changed node, is named there since the
//! last render. When the log cannot say (another map, a bulk change, too
//! many writes) everything is rebuilt. Rows of styled nodes and every row
//! while editable assets are bound are never kept.
//!
//! Only the viewer reads these rows; no script can observe the cache.
use super::world;
use hashbrown::HashMap;
use serde_json::Value as Json;

type Map<K, V> = HashMap<K, V, foldhash::fast::RandomState>;

/// What `project_parts` does with one part.
#[derive(Clone, PartialEq, Debug)]
pub(super) struct Row {
    pub(super) part: Json,
    /// The serialized size, or `None` when it is over the frame budget.
    pub(super) bytes: Option<usize>,
    /// The local character's HumanoidRootPart position.
    pub(super) focus: Option<Json>,
    pub(super) mesh_bound: bool,
}

struct Entry {
    own: bool,
    /// `None`: the part is skipped (no position or size).
    row: Option<Row>,
    deps: Box<[Box<str>]>,
}

#[derive(Default)]
pub(in crate::rust_host) struct PartProjections {
    key: Option<Key>,
    entries: Map<Box<str>, Entry>,
    /// Node id -> parts whose row read it.
    readers: Map<Box<str>, Vec<Box<str>>>,
}

#[derive(PartialEq)]
struct Key {
    cursor: world::SyncCursor,
    order: u64,
    character: Option<Box<str>>,
}

/// Rows above this many are not kept (the preview sends at most MAX_PARTS).
const MAX_ENTRIES: usize = 4096;

impl PartProjections {
    /// Bring the cache up to date with `w`: drop every row that read a node
    /// changed since the last call.
    pub(super) fn begin(&mut self, w: &world::World, character: Option<&str>) {
        let order = w.order_epoch;
        let still = self.key.as_ref().is_some_and(|key| {
            key.order == order && key.character.as_deref() == character
        });
        let mut stale = Vec::new();
        let known = still
            && self.key.as_ref().is_some_and(|key| {
                w.nodes.changes_since(key.cursor, |id| stale.push(Box::<str>::from(id)))
            });
        if !known || w.assets.active() {
            self.entries.clear();
            self.readers.clear();
        } else {
            for id in stale {
                self.forget_readers_of(&id);
                if let Some(parent) = w.nodes.parent(&id).flatten() {
                    self.forget_readers_of(&parent);
                }
            }
        }
        self.key = Some(Key {
            cursor: w.nodes.sync_cursor(),
            order,
            character: character.map(Into::into),
        });
    }

    fn forget_readers_of(&mut self, id: &str) {
        if let Some(parts) = self.readers.remove(id) {
            for part in parts {
                self.forget(&part);
            }
        }
    }

    fn forget(&mut self, part: &str) {
        let Some(entry) = self.entries.remove(part) else { return };
        for dep in entry.deps.iter() {
            if let Some(list) = self.readers.get_mut(dep) {
                list.retain(|reader| reader.as_ref() != part);
                if list.is_empty() {
                    self.readers.remove(dep);
                }
            }
        }
    }

    /// The kept row of `id` (`Some(None)`: kept as skipped), when it was
    /// built for the same `own` and no node it read is styled now (style
    /// edits are not in the node log). `styled`: whether any style applies.
    pub(super) fn get(&self, w: &world::World, id: &str, own: bool, styled: bool) -> Option<Option<Row>> {
        self.entries
            .get(id)
            .filter(|entry| entry.own == own)
            .filter(|entry| !styled || !entry.deps.iter().any(|dep| w.styling.styles(w, dep)))
            .map(|entry| entry.row.clone())
    }

    pub(super) fn keep(
        &mut self,
        w: &world::World,
        id: &str,
        own: bool,
        row: Option<Row>,
        deps: Vec<Box<str>>,
    ) {
        if w.assets.active()
            || self.entries.len() >= MAX_ENTRIES
            || deps.iter().any(|dep| w.styling.styles(w, dep))
        {
            return;
        }
        self.forget(id);
        for dep in &deps {
            let list = self.readers.entry(dep.clone()).or_default();
            if !list.iter().any(|reader| reader.as_ref() == id) {
                list.push(id.into());
            }
        }
        self.entries.insert(id.into(), Entry { own, row, deps: deps.into_boxed_slice() });
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{render, PREVIEW_CACHE_MISMATCHES, PREVIEW_CHECK_IN_TESTS};
    use crate::rust_host::editable_tests::setup;
    use std::sync::atomic::Ordering;

    /// After each edit, a render from kept rows equals one built from scratch,
    /// and every kept row equals its fresh rebuild.
    #[test]
    fn kept_part_rows_match_fresh_rows_after_every_kind_of_edit() -> mlua::Result<()> {
        let (lua, w) = setup()?;
        lua.load(
            r#"
            me=Instance.new("Model",workspace)
            Instance.new("Humanoid",me)
            root=Instance.new("Part",me);root.Name="HumanoidRootPart"
            shirt=Instance.new("Shirt",me);shirt.ShirtTemplate="rbxassetid://11"
            game.Players.LocalPlayer.Character=me
            box=Instance.new("Part",workspace);box.Name="box"
            decal=Instance.new("Decal",box);decal.Texture="rbxassetid://5"
            mesh=Instance.new("MeshPart",workspace)
            sm=Instance.new("SpecialMesh",box);sm.MeshType=Enum.MeshType.Sphere
            far=Instance.new("Part");far.Name="far"
            for i=1,20 do local p=Instance.new("Part",workspace);p.Name="p"..i;p.Position=Vector3.new(i,0,0) end
        "#,
        )
        .exec()?;
        let edits = [
            "",
            "box.Color=Color3.new(1,0,0)",
            "decal.Transparency=0.5",
            "Instance.new('Texture',box).Texture='rbxassetid://6'",
            "sm.Parent=nil",
            "sm.Parent=box; sm.Scale=Vector3.new(2,2,2)",
            "decal:Destroy()",
            "shirt.ShirtTemplate='rbxassetid://12'",
            "Instance.new('Pants',me).PantsTemplate='rbxassetid://13'",
            "root.CFrame=CFrame.new(1,2,3)",
            "box.Name='renamed'",
            "far.Parent=workspace",
            "far.Parent=me",
            "game.Players.LocalPlayer.Character=nil",
            "game.Players.LocalPlayer.Character=me",
            "workspace.p3.Parent=nil; workspace.p4:Destroy()",
            "workspace.p5.LocalTransparencyModifier=0.5",
            "mesh.Size=Vector3.new(3,3,3)",
            "Instance.new('SurfaceAppearance',mesh).Color=Color3.new(0,1,0)",
            "box.Size=Vector3.new(1e30,1,1)",
        ];
        let before = PREVIEW_CACHE_MISMATCHES.load(Ordering::Relaxed);
        for edit in edits {
            lua.load(edit).exec()?;
            let kept = render(&w)?;
            PREVIEW_CHECK_IN_TESTS.with(|on| on.set(true));
            let checked = render(&w);
            PREVIEW_CHECK_IN_TESTS.with(|on| on.set(false));
            assert_eq!(checked?, kept, "after {edit:?}");
            w.borrow().preview_parts.borrow_mut().rows = Default::default();
            let fresh = render(&w)?;
            assert_eq!(kept, fresh, "after {edit:?}");
            assert!(w.borrow().preview_parts.borrow().rows.len() > 20);
        }
        assert_eq!(PREVIEW_CACHE_MISMATCHES.load(Ordering::Relaxed), before);
        Ok(())
    }
}
