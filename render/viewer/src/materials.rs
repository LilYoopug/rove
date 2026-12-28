//! Roblox's named materials as the view draws them.
//!
//! No Roblox textures are shipped: each `Enum.Material` maps to a lighting
//! class (how light treats it: plastic, smooth, neon, glass, metal, force
//! field, ice, rough) and a procedural surface pattern drawn in the shader
//! (`shaders/scene.wgsl` `pattern`), in the part's own space in studs so it
//! moves with the part and keeps its size, as Roblox's material textures do.
//! The numbers here and there must agree.
//!
//! How much of that is drawn depends on the quality ([`detail_level`]): flat
//! colours on Low, patterns with bump on Medium (and on WebGL2 at any
//! quality), and on High also triplanar blending on curved surfaces and the
//! finest octaves.

/// How light treats a surface (the shader's `CLASS_*`).
pub mod class {
    pub const PLASTIC: u8 = 0;
    pub const SMOOTH: u8 = 1;
    pub const NEON: u8 = 2;
    pub const GLASS: u8 = 3;
    pub const METAL: u8 = 4;
    pub const FORCEFIELD: u8 = 5;
    pub const ICE: u8 = 6;
    pub const ROUGH: u8 = 7;
}

/// The procedural pattern on a surface (the shader's `detail` cases).
pub mod pattern {
    pub const NONE: u8 = 0;
    pub const FINE: u8 = 1;
    pub const WOOD: u8 = 2;
    pub const PLANKS: u8 = 3;
    pub const BRICK: u8 = 4;
    pub const MARBLE: u8 = 5;
    pub const DIAMOND: u8 = 6;
    pub const COBBLE: u8 = 7;
    pub const GRASS: u8 = 8;
    pub const FABRIC: u8 = 9;
    pub const STONE: u8 = 10;
    pub const CONCRETE: u8 = 11;
    pub const SAND: u8 = 12;
    pub const CORRODED: u8 = 13;
    pub const FOIL: u8 = 14;
    pub const LAVA: u8 = 15;
    pub const PEBBLE: u8 = 16;
    pub const SLATE: u8 = 17;
    pub const GRANITE: u8 = 18;
    pub const PAVEMENT: u8 = 19;
    pub const ASPHALT: u8 = 20;
    pub const SNOW: u8 = 21;
    pub const METAL: u8 = 22;
    pub const ICE: u8 = 23;
    pub const SANDSTONE: u8 = 24;
    pub const GROUND: u8 = 25;
    pub const LEAFY: u8 = 26;
    pub const SALT: u8 = 27;
    /// The highest pattern the shader knows.
    pub const LAST: u8 = SALT;
}

/// Detail levels (the shader's `frame.light_dir.w`).
pub mod detail {
    /// Flat colours: no pattern, no bump.
    pub const FLAT: u8 = 0;
    /// Patterns with bump from screen-space derivatives (single projection).
    pub const PATTERNS: u8 = 1;
    /// Also triplanar blending on curved surfaces and the finest octaves.
    pub const FULL: u8 = 2;
}

/// The material detail level for a quality on a backend ("webgpu", "webgl2",
/// "vulkan", ...): Low draws flat colours, Medium patterns with bump, High
/// everything; WebGL2 stops at patterns (its devices are the slow ones).
pub fn detail_level(quality: crate::Quality, backend: &str) -> u8 {
    quality_level(quality).min(backend_cap(backend))
}

/// The material detail level a quality asks for, before the backend's cap.
pub fn quality_level(quality: crate::Quality) -> u8 {
    match quality {
        crate::Quality::Low => detail::FLAT,
        crate::Quality::Medium => detail::PATTERNS,
        crate::Quality::High => detail::FULL,
    }
}

/// The highest detail level a backend gets.
pub fn backend_cap(backend: &str) -> u8 {
    if backend == "webgl2" {
        detail::PATTERNS
    } else {
        detail::FULL
    }
}

/// The highest detail level for an adapter on a backend: a software
/// rasteriser in a browser (SwiftShader, llvmpipe) shades every pattern of the
/// material shader for each pixel, about ten times the plain colour's cost, so
/// it draws flat colours whatever the quality. Native software adapters (the
/// golden-image tests' lavapipe) keep the backend's cap.
pub fn adapter_cap(backend: &str, adapter: &str) -> u8 {
    let name = adapter.to_ascii_lowercase();
    let web = backend == "webgl2" || backend == "webgpu";
    if web && ["swiftshader", "llvmpipe", "softpipe", "software", "microsoft basic render"].iter().any(|s| name.contains(s)) {
        detail::FLAT
    } else {
        backend_cap(backend)
    }
}

/// `Enum.Material` values the view knows by name.
pub mod value {
    pub const PLASTIC: u16 = 256;
    pub const SMOOTH_PLASTIC: u16 = 272;
    pub const NEON: u16 = 288;
    pub const WOOD: u16 = 512;
    pub const WOOD_PLANKS: u16 = 528;
    pub const MARBLE: u16 = 784;
    pub const BASALT: u16 = 788;
    pub const SLATE: u16 = 800;
    pub const CRACKED_LAVA: u16 = 804;
    pub const CONCRETE: u16 = 816;
    pub const LIMESTONE: u16 = 820;
    pub const GRANITE: u16 = 832;
    pub const PAVEMENT: u16 = 836;
    pub const BRICK: u16 = 848;
    pub const PEBBLE: u16 = 864;
    pub const COBBLESTONE: u16 = 880;
    pub const ROCK: u16 = 896;
    pub const SANDSTONE: u16 = 912;
    pub const CORRODED_METAL: u16 = 1040;
    pub const DIAMOND_PLATE: u16 = 1056;
    pub const FOIL: u16 = 1072;
    pub const METAL: u16 = 1088;
    pub const GRASS: u16 = 1280;
    pub const LEAFY_GRASS: u16 = 1284;
    pub const SAND: u16 = 1296;
    pub const FABRIC: u16 = 1312;
    pub const SNOW: u16 = 1328;
    pub const MUD: u16 = 1344;
    pub const GROUND: u16 = 1360;
    pub const ASPHALT: u16 = 1376;
    pub const SALT: u16 = 1392;
    pub const ICE: u16 = 1536;
    pub const GLACIER: u16 = 1552;
    pub const GLASS: u16 = 1568;
    pub const FORCE_FIELD: u16 = 1584;
    pub const AIR: u16 = 1792;
    pub const WATER: u16 = 2048;
}

/// How the view draws one `Enum.Material`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Material {
    pub name: &'static str,
    pub class: u8,
    pub pattern: u8,
}

const fn m(name: &'static str, class: u8, pattern: u8) -> Material {
    Material { name, class, pattern }
}

/// The view's material for a Roblox `Enum.Material` value. Values it doesn't
/// know (newer materials) draw as Plastic.
pub fn material(raw: u16) -> Material {
    use self::value as v;
    use class::*;
    use pattern::*;
    match raw {
        v::PLASTIC => m("Plastic", PLASTIC, FINE),
        v::SMOOTH_PLASTIC => m("SmoothPlastic", SMOOTH, NONE),
        v::NEON => m("Neon", class::NEON, NONE),
        v::WOOD => m("Wood", ROUGH, pattern::WOOD),
        v::WOOD_PLANKS => m("WoodPlanks", ROUGH, PLANKS),
        v::MARBLE => m("Marble", SMOOTH, pattern::MARBLE),
        v::BASALT => m("Basalt", ROUGH, STONE),
        v::SLATE => m("Slate", ROUGH, pattern::SLATE),
        v::CRACKED_LAVA => m("CrackedLava", ROUGH, LAVA),
        v::CONCRETE => m("Concrete", ROUGH, pattern::CONCRETE),
        v::LIMESTONE => m("Limestone", ROUGH, pattern::CONCRETE),
        v::GRANITE => m("Granite", ROUGH, pattern::GRANITE),
        v::PAVEMENT => m("Pavement", ROUGH, pattern::PAVEMENT),
        v::BRICK => m("Brick", ROUGH, pattern::BRICK),
        v::PEBBLE => m("Pebble", ROUGH, pattern::PEBBLE),
        v::COBBLESTONE => m("Cobblestone", ROUGH, COBBLE),
        v::ROCK => m("Rock", ROUGH, STONE),
        v::SANDSTONE => m("Sandstone", ROUGH, pattern::SANDSTONE),
        v::CORRODED_METAL => m("CorrodedMetal", class::METAL, CORRODED),
        v::DIAMOND_PLATE => m("DiamondPlate", class::METAL, DIAMOND),
        v::FOIL => m("Foil", class::METAL, pattern::FOIL),
        v::METAL => m("Metal", class::METAL, pattern::METAL),
        v::GRASS => m("Grass", ROUGH, pattern::GRASS),
        v::LEAFY_GRASS => m("LeafyGrass", ROUGH, LEAFY),
        v::SAND => m("Sand", ROUGH, pattern::SAND),
        v::FABRIC => m("Fabric", ROUGH, pattern::FABRIC),
        v::SNOW => m("Snow", ROUGH, pattern::SNOW),
        v::MUD => m("Mud", ROUGH, GROUND),
        v::GROUND => m("Ground", ROUGH, GROUND),
        v::ASPHALT => m("Asphalt", ROUGH, pattern::ASPHALT),
        v::SALT => m("Salt", ROUGH, pattern::SALT),
        v::ICE => m("Ice", class::ICE, pattern::ICE),
        v::GLACIER => m("Glacier", class::ICE, pattern::ICE),
        v::GLASS => m("Glass", class::GLASS, NONE),
        v::FORCE_FIELD => m("ForceField", FORCEFIELD, NONE),
        v::WATER => m("Water", class::GLASS, NONE),
        _ => m("Plastic", PLASTIC, FINE),
    }
}

/// Whether a part with this material and opacity (0..1) is drawn with the
/// transparent parts (sorted back to front, blended) rather than the opaque ones.
pub fn blended(material: &Material, opacity: f32) -> bool {
    opacity < 0.999 || material.class == class::FORCEFIELD
}

/// Whether a part with this material and opacity casts a shadow (when its
/// `CastShadow` is on): see-through parts and force fields don't.
pub fn shadows(material: &Material, opacity: f32) -> bool {
    opacity >= 0.5 && material.class != class::FORCEFIELD
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_materials_map_to_their_class_and_pattern() {
        assert_eq!(material(256), Material { name: "Plastic", class: class::PLASTIC, pattern: pattern::FINE });
        assert_eq!(material(272).class, class::SMOOTH);
        assert_eq!(material(288).class, class::NEON);
        assert_eq!(material(1568).class, class::GLASS);
        assert_eq!(material(1088).class, class::METAL);
        assert_eq!(material(1056).pattern, pattern::DIAMOND);
        assert_eq!(material(512).pattern, pattern::WOOD);
        assert_eq!(material(528).pattern, pattern::PLANKS);
        assert_eq!(material(848).pattern, pattern::BRICK);
        assert_eq!(material(1584).class, class::FORCEFIELD);
        // Unknown and newer values fall back to Plastic.
        assert_eq!(material(0).name, "Plastic");
        assert_eq!(material(4242).name, "Plastic");
    }

    #[test]
    fn every_named_material_has_a_pattern_the_shader_knows() {
        for v in [256u16, 272, 288, 512, 528, 784, 788, 800, 804, 816, 820, 832, 836, 848, 864, 880, 896, 912, 1040, 1056, 1072, 1088, 1280, 1284, 1296, 1312, 1328, 1344, 1360, 1376, 1392, 1536, 1552, 1568, 1584, 2048] {
            let mat = material(v);
            assert!(mat.pattern <= pattern::LAST, "{v}");
            assert!(mat.class <= class::ROUGH, "{v}");
            assert_ne!(mat.name, "", "{v}");
        }
    }

    #[test]
    fn force_fields_and_see_through_parts_are_blended_and_cast_no_shadow() {
        let plastic = material(256);
        assert!(!blended(&plastic, 1.0));
        assert!(blended(&plastic, 0.5));
        assert!(shadows(&plastic, 1.0));
        assert!(!shadows(&plastic, 0.3));
        let ff = material(1584);
        assert!(blended(&ff, 1.0));
        assert!(!shadows(&ff, 1.0));
    }

    #[test]
    fn the_shader_has_a_case_for_every_pattern() {
        // Each pattern number is a `case` of the shader's `pattern` switch, and
        // no case goes past the last one materials.rs knows.
        let src = include_str!("shaders/scene.wgsl");
        let start = src.find("fn pattern(").expect("the pattern function");
        let end = start + src[start..].find("\nfn weigh(").expect("the end of pattern");
        let body = &src[start..end];
        let mut seen = std::collections::BTreeSet::new();
        for line in body.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("case ") {
                for n in rest.trim_end_matches(": {").split(',') {
                    seen.insert(n.trim().trim_end_matches('u').parse::<u8>().unwrap_or_else(|_| panic!("case {n:?}")));
                }
            }
        }
        let want: std::collections::BTreeSet<u8> = (1..=pattern::LAST).collect();
        assert_eq!(seen, want);
    }

    #[test]
    fn roblox_materials_get_their_own_surfaces() {
        assert_eq!(material(value::METAL).pattern, pattern::METAL);
        assert_eq!(material(value::SLATE).pattern, pattern::SLATE);
        assert_eq!(material(value::GRANITE).pattern, pattern::GRANITE);
        assert_eq!(material(value::PEBBLE).pattern, pattern::PEBBLE);
        assert_eq!(material(value::PAVEMENT).pattern, pattern::PAVEMENT);
        assert_eq!(material(value::SNOW).pattern, pattern::SNOW);
        assert_eq!(material(value::ICE).pattern, pattern::ICE);
        assert_eq!(material(value::LEAFY_GRASS).pattern, pattern::LEAFY);
        // The smooth ones stay smooth.
        assert_eq!(material(value::SMOOTH_PLASTIC).pattern, pattern::NONE);
        assert_eq!(material(value::GLASS).pattern, pattern::NONE);
        assert_eq!(material(value::NEON).pattern, pattern::NONE);
    }

    #[test]
    fn detail_follows_the_quality_and_webgl2_stops_at_patterns() {
        use crate::Quality::*;
        assert_eq!(detail_level(Low, "webgpu"), detail::FLAT);
        assert_eq!(detail_level(Medium, "webgpu"), detail::PATTERNS);
        assert_eq!(detail_level(High, "webgpu"), detail::FULL);
        assert_eq!(detail_level(High, "vulkan"), detail::FULL);
        assert_eq!(detail_level(High, "webgl2"), detail::PATTERNS);
        assert_eq!(detail_level(Medium, "webgl2"), detail::PATTERNS);
        assert_eq!(detail_level(Low, "webgl2"), detail::FLAT);
        assert_eq!(adapter_cap("webgl2", "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero) (0x0000C0DE)), SwiftShader driver)"), detail::FLAT);
        assert_eq!(adapter_cap("webgpu", "llvmpipe (LLVM 17.0.6, 256 bits)"), detail::FLAT);
        assert_eq!(adapter_cap("webgl2", "ANGLE (Intel, Mesa Intel(R) UHD Graphics 620)"), detail::PATTERNS);
        assert_eq!(adapter_cap("vulkan", "llvmpipe (LLVM 17.0.6, 256 bits)"), detail::FULL, "native lavapipe keeps every pattern (golden images)");
        // Lowering the quality never raises the detail.
        for b in ["webgpu", "webgl2", "gl"] {
            let mut q = High;
            while let Some(lower) = q.lower() {
                assert!(detail_level(lower, b) <= detail_level(q, b));
                q = lower;
            }
        }
    }
}
