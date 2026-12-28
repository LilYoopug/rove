//! Retained clip storage, not its serialized size or asset budget.
use super::*;
use std::collections::HashSet;
use std::mem::{size_of, size_of_val};

fn optional<T>(column: &Option<Box<[T]>>) -> usize {
    column.as_deref().map_or(0, size_of_val)
}

use crate::json_bounds::{field_storage as fields, nested_storage as nested};

fn frame_bytes(frames: &Frames) -> usize {
    match frames {
        Frames::Run { .. } => 0,
        Frames::Short(v) => size_of_val(&**v),
        Frames::Long(v) => size_of_val(&**v),
    }
}

impl PoseData {
    pub(super) fn storage_bytes(&self) -> usize {
        let mut bytes = self.channels.capacity() * size_of::<Channel>()
            + self.numbers.capacity() * size_of::<NumberChannel>();
        for ch in &self.channels {
            bytes += ch.path.capacity() * size_of::<String>()
                + ch.path.iter().map(String::capacity).sum::<usize>();
            bytes += match &ch.keys {
                Keys::Wide(keys) => size_of_val(&**keys),
                Keys::Narrow(c) => {
                    frame_bytes(&c.frames)
                        + size_of_val(&*c.rotation)
                        + optional(&c.position)
                        + optional(&c.weight)
                        + optional(&c.mask_weight)
                        + optional(&c.easing)
                }
            };
        }
        for ch in &self.numbers {
            let k = &ch.keys;
            bytes += size_of_val(&*ch.path)
                + ch.path.iter().map(|s| s.len()).sum::<usize>()
                + frame_bytes(&k.frames)
                + size_of_val(&*k.values)
                + optional(&k.weights)
                + optional(&k.easing);
        }
        bytes
    }
}

impl Clip {
    pub(in super::super) fn storage_bytes(&self, rigs: &mut HashSet<*const Json>) -> usize {
        // Do not call poses(): inspecting Stats must never unpack idle data.
        let owned = self.storage.get().unwrap_or_else(|| {
            // Without `detached`, so that reports stay what they were before
            // clips could detach their keys.
            let mut bytes = size_of::<Self>() - size_of::<Option<Box<Detached>>>()
                + nested(&self.timeline)
                + self.keyframes.capacity() * size_of::<KeyframeMeta>()
                + optional(&self.event_indices)
                + size_of_val(&*self.preview_keys)
                + size_of_val(&*self.authored_rows)
                + size_of_val(&*self.repeated)
                + size_of_val(&*self.corrections)
                + size_of_val(&*self.originals)
                + size_of_val(&*self.times);
            let mut names = HashSet::new();
            let mut lists = HashSet::new();
            for frame in &self.keyframes {
                if let Some(s) = &frame.name {
                    if names.insert(s.as_ptr()) {
                        bytes += s.len();
                    }
                }
                if let Some(indices) = &frame.numbers {
                    if lists.insert(indices.as_ptr()) {
                        bytes += size_of_val(&**indices);
                    }
                }
                if let Some(rest) = &frame.rest {
                    bytes += size_of_val(&**rest) + fields(rest);
                }
            }
            bytes += match (&*self.poses.borrow(), self.detached.as_deref()) {
                (Poses::Cold { bytes, .. }, _) => bytes.len(),
                (Poses::Hot(data), None) => data.storage_bytes(),
                (Poses::Lean(_), None) => 0,
                // Reported as the clip with its keys attached would be (see
                // `Detached::cold`), whether a KeyframeSequence build has
                // unpacked the keys or not: packed; the keys it compiled; or,
                // once it has been packed, the keys unpacking gives back.
                (poses, Some(d)) => match (d.cold.get(), d.packed.get(), poses) {
                    (true, Some(Some(packed)), _) => packed,
                    _ if !d.was_cold.get() => d.hot_bytes,
                    (_, _, Poses::Hot(data)) => data.storage_bytes(),
                    _ => d.decoded.get().unwrap_or_else(|| {
                        let decoded = cold::decode(&d.bytes, d.len, &self.times)
                            .map_or(d.hot_bytes, |data| data.storage_bytes());
                        d.decoded.set(Some(decoded));
                        decoded
                    }),
                },
            };
            self.storage.set(Some(bytes));
            bytes
        });
        owned
            + self
                .rig_data
                .as_deref()
                .filter(|rig| rigs.insert(rig.as_ptr()))
                .map_or(0, |rig| {
                    size_of_val(rig) + rig.iter().map(nested).sum::<usize>()
                })
    }
}
