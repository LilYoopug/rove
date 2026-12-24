//! Where an instance sits: under Workspace, elsewhere in the DataModel, or
//! detached (destroyed, or under an instance with no parent), and which
//! WorldRoot it belongs to. A real 0.751 client answers several script calls
//! by this (24 Dec 2026). A part away from Workspace refuses the network
//! ownership API with its own message, and a Humanoid outside the DataModel
//! takes no move direction. A Humanoid whose WorldRoot is not Workspace (a
//! WorldModel, even one in Workspace, or none) is in state None and a part
//! there takes no impulse. Only in Workspace or in a WorldModel in the
//! DataModel is a part ever grounded and does an Animator step its tracks
//! (not in ReplicatedStorage, Lighting, a ViewportFrame without a WorldModel
//! or a WorldModel with no parent).
use super::world::{World, WorldRef};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    /// Under Workspace, or below an ancestor this world has not received.
    Workspace,
    /// Elsewhere in the DataModel, as in ReplicatedStorage.
    DataModel,
    /// Destroyed, or under an instance with no parent.
    Detached,
}

pub(super) fn of(ctx: &WorldRef, id: &str) -> Place {
    place_in(&ctx.borrow(), id)
}

fn place_in(world: &World, id: &str) -> Place {
    let mut cursor = id;
    for _ in 0..100_000 {
        let Some((class, live, parent)) = world.nodes.ancestry_ref(cursor) else {
            return Place::Workspace;
        };
        if !live {
            return Place::Detached;
        }
        if class == "Workspace" {
            return Place::Workspace;
        }
        match parent {
            Some(parent) => cursor = parent,
            // A snapshot may hold a service with no DataModel above it.
            None if class == "DataModel" || world.services.values().any(|s| s == cursor) => {
                return Place::DataModel
            }
            None => return Place::Detached,
        }
    }
    Place::Workspace
}

/// The WorldRoot an instance belongs to: the nearest Workspace or WorldModel
/// above it, itself included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Root {
    /// Workspace, or below an ancestor this world has not received.
    Workspace,
    /// A WorldModel anywhere: in Workspace, a ViewportFrame, ReplicatedStorage
    /// or under no parent at all.
    WorldModel {
        /// Whether the WorldModel itself is in the DataModel.
        in_data_model: bool,
    },
}

/// None when the instance is destroyed (its record forgotten included), under
/// a destroyed ancestor, or in no WorldRoot (ReplicatedStorage, or a tree with
/// no parent).
pub(super) fn root(ctx: &WorldRef, id: &str) -> Option<Root> {
    let world = ctx.borrow();
    // A track keeps its Animator's id after the world forgot that destroyed
    // Animator; only an ancestor this world has not received may be anywhere.
    world.nodes.ancestry_ref(id)?;
    let mut cursor = id;
    for _ in 0..100_000 {
        let Some((class, live, parent)) = world.nodes.ancestry_ref(cursor) else {
            return Some(Root::Workspace);
        };
        if !live {
            return None;
        }
        match class {
            "Workspace" => return Some(Root::Workspace),
            "WorldModel" => {
                return Some(Root::WorldModel {
                    in_data_model: place_in(&world, cursor) != Place::Detached,
                })
            }
            _ => cursor = parent?,
        }
    }
    Some(Root::Workspace)
}

/// Whether the instance is in a WorldRoot that runs: Workspace, or a
/// WorldModel in the DataModel (in ReplicatedStorage or a ViewportFrame too),
/// not a WorldModel with no parent (real 0.751 client, 24 Dec 2026).
pub(super) fn in_running_world(ctx: &WorldRef, id: &str) -> bool {
    match root(ctx, id) {
        Some(Root::Workspace) => true,
        Some(Root::WorldModel { in_data_model }) => in_data_model,
        None => false,
    }
}
