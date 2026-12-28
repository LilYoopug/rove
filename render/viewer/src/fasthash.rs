//! A fast hasher for the view's maps keyed by part and asset ids (the
//! standard SipHash is built to resist chosen keys, which ids from our own
//! worker don't need, and costs a frame of 20 000 parts several lookups each).

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

/// Multiply-rotate hashing (the Fx hash rustc uses) over whole words.
#[derive(Clone, Copy, Default)]
pub struct Fx(u64);

const K: u64 = 0x517c_c1b7_2722_0a95;

impl Fx {
    #[inline]
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(K);
    }
}

impl Hasher for Fx {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for c in &mut chunks {
            self.add(u64::from_le_bytes(c.try_into().unwrap()));
        }
        let rest = chunks.remainder();
        if !rest.is_empty() {
            let mut last = [0u8; 8];
            last[..rest.len()].copy_from_slice(rest);
            self.add(u64::from_le_bytes(last));
        }
    }
    #[inline]
    fn write_u8(&mut self, v: u8) {
        self.add(v as u64);
    }
    #[inline]
    fn write_u32(&mut self, v: u32) {
        self.add(v as u64);
    }
    #[inline]
    fn write_u64(&mut self, v: u64) {
        self.add(v);
    }
    #[inline]
    fn write_usize(&mut self, v: usize) {
        self.add(v as u64);
    }
    #[inline]
    fn finish(&self) -> u64 {
        // The high bits carry the mixing; hashbrown takes its control byte from the top.
        self.0
    }
}

pub type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<Fx>>;
pub type FastSet<K> = HashSet<K, BuildHasherDefault<Fx>>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meshes::MeshKey;

    #[test]
    fn ids_and_mesh_keys_hash_apart_and_maps_work() {
        let mut m: FastMap<u32, u32> = FastMap::default();
        for i in 0..50_000u32 {
            m.insert(i * 7, i);
        }
        assert_eq!(m.len(), 50_000);
        assert_eq!(m.get(&(7 * 49_999)), Some(&49_999));
        assert!(!m.contains_key(&3));
        let mut keys: FastSet<(bool, bool, MeshKey)> = FastSet::default();
        for id in 0..1000u64 {
            keys.insert((false, true, MeshKey::Asset(id)));
            keys.insert((true, false, MeshKey::Asset(id)));
        }
        keys.insert((false, false, MeshKey::Block));
        assert_eq!(keys.len(), 2001);
        let hash = |v: u64| {
            let mut h = Fx::default();
            h.write_u64(v);
            h.finish()
        };
        assert_ne!(hash(1), hash(2));
        let mut a = Fx::default();
        a.write(b"abcdefghij");
        let mut b = Fx::default();
        b.write(b"abcdefghik");
        assert_ne!(a.finish(), b.finish());
    }
}
