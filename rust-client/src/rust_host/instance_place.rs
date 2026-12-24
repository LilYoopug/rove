//! Where an instance sits: under Workspace, elsewhere in the DataModel, or
//! detached (destroyed, or under an instance with no parent). A real 0.751
//! client answers several script calls by this (24 Dec 2026): a Humanoid
//! away from Workspace is in state None, one outside the DataModel takes no
//! move direction, and a part away from Workspace is never grounded, takes
//! no impulse and refuses the network ownership API with its own message.
use super::world::WorldRef;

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
    let world = ctx.borrow();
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
