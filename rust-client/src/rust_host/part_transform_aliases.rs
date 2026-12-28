//! Derive transform aliases from a received canonical frame without keeping
//! stale aliases from an earlier local move.
use super::*;
use crate::engine_world_projection::ProjectedNode;

// Use this before expanding a projected overlay. An independently received
// alias (including a joint update) can win over an older frame. On write
// the stepper keeps just those aliases explicit; on read a later receipt
// can take priority by clearing that alias's local override.
pub(crate) fn independent(
    data: Option<&world::NodeData>,
    projected: Option<&ProjectedNode>,
    key: &str,
) -> bool {
    AliasReads::new(data, projected).independent(key)
}

/// `independent` for several aliases of one part: the reads every answer
/// shares (the CFrame's revision and joint receipt, and the projected frame
/// winner behind Position's and CFrame's revisions) are made once. Each is a
/// pure read of the node, so the answers are those of `independent`. Hold it
/// only while nothing writes the part.
pub(crate) struct AliasReads<'a> {
    data: Option<&'a world::NodeData>,
    projected: Option<&'a ProjectedNode>,
    winner: rove_client_core::runtime_snapshot::FrameWinner,
    frame_received: std::cell::OnceCell<bool>,
    frame_revision: std::cell::OnceCell<u64>,
}

impl<'a> AliasReads<'a> {
    pub(crate) fn new(data: Option<&'a world::NodeData>, projected: Option<&'a ProjectedNode>) -> Self {
        Self {
            data,
            projected,
            winner: Default::default(),
            frame_received: Default::default(),
            frame_revision: Default::default(),
        }
    }

    fn revision(&self, name: &str) -> u64 {
        self.data.and_then(|d| d.revisions.get(name).copied())
            .or_else(|| self.projected?.revision_sharing(name, &self.winner).ok().flatten()?.as_u64())
            .unwrap_or(0)
    }

    pub(crate) fn independent(&self, key: &str) -> bool {
        let shared = self.independent_shared(key);
        #[cfg(test)]
        if crate::rust_host::rigpose_identity::checking() {
            assert_eq!(shared, independent_unshared(self.data, self.projected, key), "independent alias {key}");
            crate::rust_host::rigpose_identity::note("independent");
        }
        shared
    }

    fn independent_shared(&self, key: &str) -> bool {
        let data = self.data;
        if data.is_some_and(|d| received_joint_property_ref(d, key).is_some()) {
            return true;
        }
        let seq = self.revision(key);
        seq != 0
            && (*self.frame_received.get_or_init(|| {
                data.is_some_and(|d| received_joint_property_ref(d, "CFrame").is_some())
            }) || seq > *self.frame_revision.get_or_init(|| self.revision("CFrame")))
    }
}

/// The original `independent`, kept to prove `AliasReads` answers the same.
#[cfg(test)]
pub(crate) fn independent_unshared(
    data: Option<&world::NodeData>,
    projected: Option<&ProjectedNode>,
    key: &str,
) -> bool {
    if data.is_some_and(|d| received_joint_property_ref(d, key).is_some()) {
        return true;
    }
    let revision = |name: &str| {
        data.and_then(|d| d.revisions.get(name).copied())
            .or_else(|| projected?.revision(name).ok().flatten()?.as_u64())
            .unwrap_or(0)
    };
    let seq = revision(key);
    seq != 0
        && (data.is_some_and(|d| received_joint_property_ref(d, "CFrame").is_some())
            || seq > revision("CFrame"))
}

pub(crate) fn local_frame<'a>(
    data: &'a world::NodeData,
    projected: Option<&ProjectedNode>,
    key: &str,
) -> Option<&'a Json> {
    let frame = data.local_overrides.get("CFrame")?;
    if data.local_overrides.contains_key(key) || independent(Some(data), projected, key) {
        return None;
    }
    Some(frame)
}

/// The stored value, borrowed where the node holds it: a part's Position is
/// read constantly, and copying its whole CFrame for each read was a third of
/// the cost.
fn raw<'a>(node: &'a world::Node, key: &str) -> Option<std::borrow::Cow<'a, Json>> {
    raw_in(node, node.projected.as_ref(), key)
}
fn raw_in<'a>(
    data: &'a world::NodeData,
    projected: Option<&ProjectedNode>,
    key: &str,
) -> Option<std::borrow::Cow<'a, Json>> {
    use std::borrow::Cow;
    if let Some(value) = data.local_overrides.get(key) {
        return Some(Cow::Borrowed(value));
    }
    if let Some(value) = received_joint_property_ref(data, key) {
        return Some(Cow::Borrowed(value));
    }
    if let Some(projected) = projected {
        // Match get_property_from_projected: a pre-create update may be
        // the only copy of this frame. An explicit projected nil still wins.
        projected.property(key).ok()?.map(Cow::Owned).or_else(|| {
            if projected.has_property(key) { return None; }
            data.properties.local(key).map(Cow::Borrowed)
        })
    } else {
        data.properties.get(key).map(Cow::Borrowed)
    }
}
fn revision(node: &world::Node, key: &str) -> u64 {
    revision_in(node, node.projected.as_ref(), key)
}
fn revision_in(data: &world::NodeData, projected: Option<&ProjectedNode>, key: &str) -> u64 {
    if let Some(value) = received_joint_revision(data, key) { return value; }
    data.revisions
        .get(key)
        .copied()
        .or_else(|| {
            projected
                .and_then(|p| p.revision(key).ok().flatten())
                .and_then(|v| v.as_u64())
        })
        .unwrap_or(0)
}
pub(crate) fn alias(node: &world::Node, key: &str) -> Option<mlua::Result<Json>> {
    alias_in(&node.class_name, node, node.projected.as_ref(), key)
}
/// `alias` over a node's parts, for a received record read with its local data
/// in place (no temporary `Node`).
pub(crate) fn alias_in(
    class_name: &str,
    data: &world::NodeData,
    projected: Option<&ProjectedNode>,
    key: &str,
) -> Option<mlua::Result<Json>> {
    if !matches!(key, "Position" | "Orientation" | "Rotation")
        || !world::class_chain(class_name)
            .iter()
            .any(|c| c == "BasePart")
    {
        return None;
    }
    let cf = raw_in(data, projected, "CFrame")?;
    let cf = cf.as_ref();
    if revision_in(data, projected, key) > revision_in(data, projected, "CFrame")
        && raw_in(data, projected, key).is_some()
    {
        return None;
    }
    // BasePart aliases must always answer: games iterate every part and read
    // `.Position` (loading-screen map framing), and a missing transform in a
    // partial snapshot should yield the pivot's position, not a runtime error.
    Some(match from_frame(cf, key) {
        Ok(value) => Ok(value),
        Err(_) if key == "Position" => Ok(json!({"$vector3":[0.,0.,0.]})),
        Err(e) => Err(e),
    })
}
/// `alias(node, "Position")` as numbers, without building JSON: None where
/// `alias` answers None, Some(Err) where it errs.
pub(crate) fn position(node: &world::Node) -> Option<mlua::Result<[f64; 3]>> {
    if !world::class_chain(&node.class_name).iter().any(|c| c == "BasePart") {
        return None;
    }
    let cf = raw(node, "CFrame")?;
    if revision(node, "Position") > revision(node, "CFrame") && raw(node, "Position").is_some() {
        return None;
    }
    Some(Ok(position_from_frame(cf.as_ref())))
}

pub(crate) fn position_from_frame(cf: &Json) -> [f64; 3] {
    let p = cf.get("$cframe").and_then(|c| c.get("position")).and_then(Json::as_array);
    match p {
        Some(v) if v.len() == 3 => {
            let n = |i: usize| v[i].as_f64().filter(|x| x.is_finite());
            match (n(0), n(1), n(2)) {
                (Some(x), Some(y), Some(z)) => [x, y, z],
                _ => [0., 0., 0.],
            }
        }
        // `alias` answers the origin when the frame has no usable position.
        _ => [0., 0., 0.],
    }
}
#[test]
fn compact_rotations_match_explicit_part_aliases() {
    let mut valid = 0;
    for id in 1..=36 {
        let matrix = crate::rust_host::cframe::axis_aligned_rotation(id);
        for compact in [
            json!({"$cframe":{"position":[1,2,3],"rotation_id":id}}),
            json!({"$cframe":{"position":[1,2,3],"rotation":id}}),
        ] {
            for key in ["Orientation", "Rotation"] {
                if let Some(rotation) = matrix {
                    let full = json!({"$cframe":{"position":[1,2,3],"rotation":rotation}});
                    assert_eq!(from_frame(&compact, key).unwrap(), from_frame(&full, key).unwrap());
                } else {
                    assert!(from_frame(&compact, key).is_err());
                }
            }
        }
        valid += usize::from(matrix.is_some());
    }
    assert_eq!(valid, 24);
    let packed = json!({"$cframe":{"position":[1,2,3],"rotation":"0000000000c0"}});
    let identity = json!({"$cframe":{"position":[1,2,3],"rotation_id":2}});
    assert_eq!(from_frame(&packed, "Orientation").unwrap(), from_frame(&identity, "Orientation").unwrap());
    for invalid in [json!(99), json!("invalid"), json!(null), json!([1,2])] {
        let frame = json!({"$cframe":{"position":[1,2,3],"rotation":invalid}});
        assert!(from_frame(&frame, "Rotation").is_err());
    }
}

/// Use the same projection for reads and per-action notifications.
pub(crate) fn from_frame(cf: &Json, key: &str) -> mlua::Result<Json> {
    if key == "Position" {
        let p = cf.get("$cframe").and_then(|v| v.get("position")).and_then(Json::as_array);
        if p.is_some_and(|v| {
            v.len() == 3 && v.iter().all(|v| v.as_f64().is_some_and(f64::is_finite))
        }) {
            Ok(json!({"$vector3":p.unwrap()}))
        } else {
            Err(err("part position is unavailable"))
        }
    } else {
        cframe_from_json(cf)
            .map(|frame| json!({"$vector3":part_euler_angles(frame.rotation,key=="Orientation")}))
    }
}

pub(crate) fn clear_overrides(node: &mut world::Node, key: &str) {
    // ReplicationPV is the server's pose and velocity of a part it simulates
    // (instance state replication, the path a server NPC's movement takes): it
    // supersedes a local pose as a received CFrame does, and its velocities
    // supersede local ones. Leaving a local CFrame in place (one written by
    // in-VM physics, say) hid every later pose: weird strict dad's NPC stayed
    // where that local step left him, mid-air and still "moving", for minutes.
    if matches!(key, "CFrame" | "ReplicationPV")
        && world::class_chain(&node.class_name)
            .iter()
            .any(|c| c == "BasePart")
    {
        for key in ["CFrame", "Position", "Orientation", "Rotation"] {
            node.local_overrides.remove(key);
        }
        if key == "ReplicationPV" {
            for key in ["AssemblyLinearVelocity", "AssemblyAngularVelocity", "Velocity", "RotVelocity"] {
                node.local_overrides.remove(key);
            }
        }
    }
}
