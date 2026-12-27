//! Smooth terrain in the scene stream (`caps: ["terrain"]`).
//!
//! The worker decodes the terrain the server replicates (cluster packets,
//! the same voxels `Terrain.SmoothGrid` saves) and sends it as blocks of
//! 16 x 16 x 16 voxels (a voxel is 4 studs: a block is 64 studs a side),
//! nearest the view's focus first. The viewer meshes them.
//!
//! ```text
//! TERRAIN       water_color:u8x3 water_transparency:u8 water_reflectance:u8
//!               wave_size:f32 wave_speed:f32 colors:u8x3[23]
//! TERRAIN_BLOCK x:i32 y:i32 z:i32 runs[..]        (block coordinates: voxel / 16)
//! TERRAIN_DEL   x:i32 y:i32 z:i32
//! ```
//!
//! `runs` are the block's 4096 voxels, X fastest, then Z, then Y (the order
//! SmoothGrid uses), as runs: a flag byte (bits 0-4 the material index, bit
//! 5 a water occupancy byte follows, bit 6 a solid occupancy byte follows
//! (else 255), bit 7 a count byte follows: count - 1, else 1), then those
//! bytes in that order. Material indices are SmoothGrid's (`MATERIALS`).

/// Voxels per block side.
pub const BLOCK: usize = 16;
/// Voxels per block.
pub const BLOCK_VOXELS: usize = BLOCK * BLOCK * BLOCK;
/// Studs per voxel side.
pub const VOXEL_STUDS: f32 = 4.0;
/// Studs per block side.
pub const BLOCK_STUDS: f32 = VOXEL_STUDS * BLOCK as f32;
/// The most bytes a block's runs can take (4 per voxel).
pub const MAX_RUN_BYTES: usize = 4 * BLOCK_VOXELS;

/// Material indices (SmoothGrid's slot order).
pub const AIR: u8 = 0;
pub const WATER: u8 = 1;
pub const MATERIAL_COUNT: usize = 23;

/// SmoothGrid material index -> `Enum.Material` value and name.
pub const MATERIALS: [(u16, &str); MATERIAL_COUNT] = [
    (1792, "Air"),
    (2048, "Water"),
    (1280, "Grass"),
    (800, "Slate"),
    (816, "Concrete"),
    (848, "Brick"),
    (1296, "Sand"),
    (528, "WoodPlanks"),
    (896, "Rock"),
    (1552, "Glacier"),
    (1328, "Snow"),
    (912, "Sandstone"),
    (1344, "Mud"),
    (788, "Basalt"),
    (1360, "Ground"),
    (804, "CrackedLava"),
    (1376, "Asphalt"),
    (880, "Cobblestone"),
    (1536, "Ice"),
    (1284, "LeafyGrass"),
    (1392, "Salt"),
    (820, "Limestone"),
    (836, "Pavement"),
];

/// `Terrain.MaterialColors`' defaults (a new place's), by material index.
pub const DEFAULT_COLORS: [[u8; 3]; MATERIAL_COUNT] = [
    [0, 0, 0],
    [0, 0, 0],
    [106, 127, 63],
    [63, 127, 107],
    [127, 102, 63],
    [138, 86, 62],
    [143, 126, 95],
    [139, 109, 79],
    [102, 108, 111],
    [101, 176, 234],
    [195, 199, 218],
    [137, 90, 71],
    [58, 46, 36],
    [30, 30, 37],
    [102, 92, 59],
    [232, 156, 74],
    [115, 123, 107],
    [132, 123, 90],
    [129, 194, 224],
    [115, 132, 74],
    [198, 189, 181],
    [206, 173, 148],
    [148, 148, 140],
];

/// One voxel: material index, solid occupancy and water occupancy (0..=255).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Voxel {
    pub material: u8,
    pub solid: u8,
    pub water: u8,
}

impl Voxel {
    pub const AIR: Voxel = Voxel { material: AIR, solid: 0, water: 0 };

    /// The same voxel with one meaning per state: air is all zero, a voxel of
    /// only water is the Water material with its occupancy as `water`, and an
    /// unknown material reads as air (or its water).
    pub fn normal(self) -> Voxel {
        let Voxel { material, solid, water } = self;
        if material == WATER {
            return Voxel { material: WATER, solid: 0, water: solid.max(water) };
        }
        if material == AIR || material as usize >= MATERIAL_COUNT || solid == 0 {
            return if water > 0 { Voxel { material: WATER, solid: 0, water } } else { Voxel::AIR };
        }
        Voxel { material, solid, water: if solid == 255 { 0 } else { water } }
    }
}

/// The index of a voxel in a block: X fastest, then Z, then Y.
pub fn index(x: usize, y: usize, z: usize) -> usize {
    x + BLOCK * (z + BLOCK * y)
}

/// The runs of a block's voxels (`voxels.len()` must be `BLOCK_VOXELS`).
pub fn encode_runs(voxels: &[Voxel]) -> Vec<u8> {
    debug_assert_eq!(voxels.len(), BLOCK_VOXELS);
    let mut out = Vec::new();
    let mut i = 0;
    while i < voxels.len() {
        let v = voxels[i].normal();
        let mut n = 1;
        while i + n < voxels.len() && n < 256 && voxels[i + n].normal() == v {
            n += 1;
        }
        let mut flag = v.material & 0x1f;
        if v.water != 0 {
            flag |= 0x20;
        }
        let partial = v.material != AIR && v.material != WATER && v.solid != 255;
        if partial {
            flag |= 0x40;
        }
        if n > 1 {
            flag |= 0x80;
        }
        out.push(flag);
        if v.water != 0 {
            out.push(v.water);
        }
        if partial {
            out.push(v.solid);
        }
        if n > 1 {
            out.push((n - 1) as u8);
        }
        i += n;
    }
    out
}

/// Reads runs into `out` (`BLOCK_VOXELS` long). False when they are damaged
/// (too short, too long, or past the end); `out` is then all air.
pub fn decode_runs(runs: &[u8], out: &mut [Voxel]) -> bool {
    let ok = (|| -> Option<()> {
        let mut at = 0;
        let mut filled = 0;
        while filled < out.len() {
            let flag = *runs.get(at)?;
            at += 1;
            let material = flag & 0x1f;
            let mut water = 0;
            let mut solid = if material == AIR || material == WATER { 0 } else { 255 };
            if flag & 0x20 != 0 {
                water = *runs.get(at)?;
                at += 1;
            }
            if flag & 0x40 != 0 {
                solid = *runs.get(at)?;
                at += 1;
            }
            let mut n = 1;
            if flag & 0x80 != 0 {
                n = *runs.get(at)? as usize + 1;
                at += 1;
            }
            if filled + n > out.len() {
                return None;
            }
            out[filled..filled + n].fill(Voxel { material, solid, water }.normal());
            filled += n;
        }
        (at == runs.len()).then_some(())
    })();
    if ok.is_none() {
        out.fill(Voxel::AIR);
    }
    ok.is_some()
}

/// Whether a block's runs hold nothing but air.
pub fn runs_are_air(runs: &[u8]) -> bool {
    // All-air runs are 16 runs of 256 ([0x80, 0xff] each).
    runs.len() == 2 * BLOCK_VOXELS / 256 && runs.chunks(2).all(|r| r == [0x80, 0xff])
}

/// `Terrain`'s look: water and material colours.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerrainLook {
    /// `WaterColor`, sRGB 0..255.
    pub water_color: [u8; 3],
    /// `WaterTransparency` * 255.
    pub water_transparency: u8,
    /// `WaterReflectance` * 255.
    pub water_reflectance: u8,
    /// `WaterWaveSize` (studs, 0..1) and `WaterWaveSpeed` (0..100).
    pub wave_size: f32,
    pub wave_speed: f32,
    /// `MaterialColors` by material index (Air and Water unused).
    pub colors: [[u8; 3]; MATERIAL_COUNT],
}

impl Default for TerrainLook {
    /// Roblox's defaults for a new place.
    fn default() -> Self {
        TerrainLook {
            water_color: [13, 84, 92],
            water_transparency: 77,
            water_reflectance: 255,
            wave_size: 0.15,
            wave_speed: 10.0,
            colors: DEFAULT_COLORS,
        }
    }
}

/// The terrain a viewer holds: each block's runs, as the stream sent them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TerrainState {
    pub look: TerrainLook,
    pub blocks: std::collections::HashMap<[i32; 3], Vec<u8>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<Voxel> {
        let mut v = vec![Voxel::AIR; BLOCK_VOXELS];
        for y in 0..BLOCK {
            for z in 0..BLOCK {
                for x in 0..BLOCK {
                    let h = 5 + (x + z) % 4;
                    v[index(x, y, z)] = if y < h {
                        Voxel { material: 2 + (x % 3) as u8, solid: 255, water: 0 }
                    } else if y == h {
                        Voxel { material: 6, solid: (x * 16) as u8, water: if z > 8 { 100 } else { 0 } }
                    } else if y < 10 && z > 8 {
                        Voxel { material: WATER, solid: 0, water: 255 }
                    } else {
                        Voxel::AIR
                    };
                }
            }
        }
        v
    }

    #[test]
    fn runs_round_trip_mixed_voxels() {
        let voxels = sample();
        let runs = encode_runs(&voxels);
        assert!(runs.len() <= MAX_RUN_BYTES);
        let mut back = vec![Voxel::AIR; BLOCK_VOXELS];
        assert!(decode_runs(&runs, &mut back));
        let normal: Vec<Voxel> = voxels.iter().map(|v| v.normal()).collect();
        assert_eq!(back, normal);
    }

    #[test]
    fn uniform_blocks_are_tiny_and_air_is_recognised() {
        let air = encode_runs(&vec![Voxel::AIR; BLOCK_VOXELS]);
        assert!(runs_are_air(&air));
        let rock = encode_runs(&vec![Voxel { material: 8, solid: 255, water: 0 }; BLOCK_VOXELS]);
        assert_eq!(rock.len(), 32);
        assert!(!runs_are_air(&rock));
        // The worst case still fits a record.
        let mut noisy = vec![Voxel::AIR; BLOCK_VOXELS];
        for (i, v) in noisy.iter_mut().enumerate() {
            *v = Voxel { material: 2 + (i % 2) as u8, solid: (i % 250) as u8 + 1, water: (i % 7) as u8 + 1 };
        }
        assert!(encode_runs(&noisy).len() <= MAX_RUN_BYTES);
    }

    #[test]
    fn damaged_runs_read_as_air() {
        let runs = encode_runs(&sample());
        let mut out = vec![Voxel { material: 2, solid: 255, water: 0 }; BLOCK_VOXELS];
        assert!(!decode_runs(&runs[..runs.len() - 1], &mut out));
        assert!(out.iter().all(|v| *v == Voxel::AIR));
        let mut longer = runs.clone();
        longer.push(0);
        assert!(!decode_runs(&longer, &mut out));
        assert!(!decode_runs(&[0x80, 0xff], &mut out));
    }

    #[test]
    fn voxels_have_one_form_each() {
        assert_eq!(Voxel { material: 0, solid: 255, water: 0 }.normal(), Voxel::AIR);
        assert_eq!(Voxel { material: 1, solid: 200, water: 0 }.normal(), Voxel { material: 1, solid: 0, water: 200 });
        assert_eq!(Voxel { material: 5, solid: 0, water: 40 }.normal(), Voxel { material: 1, solid: 0, water: 40 });
        assert_eq!(Voxel { material: 5, solid: 255, water: 40 }.normal(), Voxel { material: 5, solid: 255, water: 0 });
        assert_eq!(Voxel { material: 40, solid: 255, water: 0 }.normal(), Voxel::AIR);
    }
}
