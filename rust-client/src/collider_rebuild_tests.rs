//! The own character's collision world, rebuilt with a kept memo over random
//! world changes, must be the world a fresh memo builds from the same view:
//! every collider, its support key and material, the surface motion table and
//! the support bookkeeping the prediction reads. A Brookhaven-sized city also
//! times one rebuild (ignored test, run by hand).
use super::*;
use serde_json::json;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    fn range(&mut self, a: f64, b: f64) -> f64 { a + (b - a) * self.next() }
    fn below(&mut self, n: usize) -> usize { ((self.next() * n as f64) as usize).min(n.saturating_sub(1)) }
}

fn rotation(r: &mut Rng) -> Vec<f64> {
    if r.next() < 0.5 { return vec![1.,0.,0., 0.,1.,0., 0.,0.,1.]; }
    let (a, b, c) = (r.range(-3.2, 3.2), r.range(-0.5, 0.5), r.range(-0.5, 0.5));
    let (sa, ca, sb, cb, sc, cc) = (a.sin(), a.cos(), b.sin(), b.cos(), c.sin(), c.cos());
    vec![ca*cb, ca*sb*sc - sa*cc, ca*sb*cc + sa*sc,
        sa*cb, sa*sb*sc + ca*cc, sa*sb*cc - ca*sc,
        -sb, cb*sc, cb*cc]
}

pub(super) fn city_parents() -> HashMap<String, String> {
    HashMap::from([
        ("Part".into(), "BasePart".into()),
        ("SpawnLocation".into(), "Part".into()),
        ("MeshPart".into(), "BasePart".into()),
        ("WedgePart".into(), "BasePart".into()),
        ("CornerWedgePart".into(), "BasePart".into()),
        ("TrussPart".into(), "BasePart".into()),
        ("UnionOperation".into(), "BasePart".into()),
    ])
}

/// A city: nested models of anchored parts (blocks, wedges, trusses,
/// meshes), decorations that are not parts, conveyors, welded vehicles of
/// loose parts, NPC rigs, no-collision rules, and parts in storage that can
/// stream into Workspace. `blocks` models of 4 x `per` parts each.
pub(super) struct City {
    pub store: rove_client_core::world::WorldStore,
    next_id: u64,
    seq: u64,
    parts: Vec<String>,
    containers: Vec<String>,
    hexes: Vec<String>,
}

const STORAGE: &str = "1:20";

impl City {
    pub fn new(seed: u64, blocks: usize, per: usize) -> Self {
        let mut r = Rng(0x9e3779b97f4a7c15 ^ seed.wrapping_mul(0x2545f4914f6cdd1d));
        let hexes: Vec<String> = [0u8, 3, 5].iter().map(|&k| crate::physical_config::tests::platform_hex(k)).collect();
        let mut nodes = vec![
            json!({"id":"1:1","class_name":"Players","parent":null,"properties":{}}),
            json!({"id":"1:2","class_name":"Player","parent":"1:1","properties":{"UserId":42,"Character":{"$ref":"1:3"}}}),
            json!({"id":"1:3","class_name":"Model","parent":"1:4","properties":{}}),
            json!({"id":"1:4","class_name":"Workspace","parent":null,"properties":{"Gravity":196.2}}),
            json!({"id":"1:5","class_name":"Humanoid","parent":"1:3","properties":{"WalkSpeed":16.0}}),
            json!({"id":"1:6","class_name":"Part","name":"HumanoidRootPart","parent":"1:3","properties":{
                "CFrame":{"$cframe":{"position":[0,6,0]}},"Size":{"$vector3":[2,2,1]},
                "Anchored":false,"CanCollide":true,"NetworkOwnerV3":7.,"AssemblyRootPart":{"$ref":"1:6"}}}),
            json!({"id":"1:7","class_name":"SpawnLocation","parent":"1:4","properties":{
                "Anchored":true,"CanCollide":true,"Size":{"$vector3":[400,1,400]},
                "CFrame":{"position":[0,-0.5,0],"rotation_id":2}}}),
            json!({"id":"1:8","class_name":"Part","name":"Torso","parent":"1:3","properties":{
                "CFrame":{"$cframe":{"position":[0,6,0]}},"Size":{"$vector3":[2,2,1]},
                "Anchored":false,"CanCollide":true}}),
            json!({"id":"1:20","class_name":"Folder","parent":null,"properties":{}}),
        ];
        let mut city = City { store: rove_client_core::world::WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[]})).unwrap(),
            next_id: 100, seq: 10, parts: Vec::new(), containers: vec!["1:4".into()], hexes };
        let span = (blocks as f64).sqrt().ceil() * 60.;
        for b in 0..blocks {
            let model = city.id();
            nodes.push(json!({"id":model,"class_name":"Model","parent":"1:4","properties":{}}));
            city.containers.push(model.clone());
            let origin = [r.range(-span, span), 0., r.range(-span, span)];
            for _ in 0..4 {
                let inner = city.id();
                nodes.push(json!({"id":inner,"class_name":"Model","parent":model,"properties":{}}));
                city.containers.push(inner.clone());
                for k in 0..per {
                    let node = city.part(&mut r, &inner, origin, k);
                    nodes.push(node);
                    // Decorations: most instances in a real place are not parts.
                    if k % 2 == 0 {
                        let id = city.id();
                        let class = ["Decal","Texture","Script","SurfaceAppearance","StringValue"][k % 5];
                        nodes.push(json!({"id":id,"class_name":class,"parent":city.parts.last().unwrap(),"properties":{}}));
                    }
                }
            }
            if b % 7 == 0 {
                // A welded vehicle of loose parts on a loose root.
                let car = city.id();
                nodes.push(json!({"id":car,"class_name":"Model","parent":"1:4","properties":{}}));
                let root = city.id();
                let at = [origin[0], 3., origin[2] + 20.];
                nodes.push(json!({"id":root,"class_name":"Part","parent":car,"properties":{"Anchored":false,"CanCollide":true,
                    "Size":{"$vector3":[6,1,10]},"CFrame":{"$cframe":{"position":at}},
                    "AssemblyLinearVelocity":{"$vector3":[r.range(-5.,5.),0,0]},"AssemblyRootPart":{"$ref":root}}}));
                city.parts.push(root.clone());
                for k in 0..6 {
                    let piece = city.id();
                    let off = [r.range(-3.,3.), 1. + k as f64 * 0.5, r.range(-4.,4.)];
                    nodes.push(json!({"id":piece,"class_name":"Part","parent":car,"properties":{"Anchored":false,"CanCollide":k % 3 != 0,
                        "Size":{"$vector3":[1,1,1]},"CFrame":{"$cframe":{"position":[at[0]+off[0],at[1]+off[1],at[2]+off[2]]}},
                        "AssemblyRootPart":{"$ref":root}}}));
                    city.parts.push(piece.clone());
                    let weld = city.id();
                    nodes.push(json!({"id":weld,"class_name":"WeldConstraint","parent":car,"properties":{
                        "Part0Internal":{"$ref":root},"Part1Internal":{"$ref":piece},
                        "CFrame0":{"position":off,"rotation_id":2}}}));
                }
            }
            if b % 11 == 3 {
                // An NPC rig: a Humanoid model's parts never collide here.
                let npc = city.id();
                nodes.push(json!({"id":npc,"class_name":"Model","parent":"1:4","properties":{}}));
                let hum = city.id();
                nodes.push(json!({"id":hum,"class_name":"Humanoid","parent":npc,"properties":{}}));
                let torso = city.id();
                nodes.push(json!({"id":torso,"class_name":"Part","parent":npc,"properties":{"Anchored":false,"CanCollide":true,
                    "Size":{"$vector3":[2,2,1]},"CFrame":{"$cframe":{"position":[origin[0],3,origin[2]]}}}}));
                city.parts.push(torso.clone());
                for k in 0..4 {
                    let limb = city.id();
                    nodes.push(json!({"id":limb,"class_name":"Part","parent":npc,"properties":{"Anchored":false,"CanCollide":true,
                        "Size":{"$vector3":[1,2,1]},"CFrame":{"$cframe":{"position":[origin[0]+k as f64,1,origin[2]]}}}}));
                    city.parts.push(limb.clone());
                    let motor = city.id();
                    nodes.push(json!({"id":motor,"class_name":"Motor6D","parent":torso,"properties":{
                        "Part0":{"$ref":torso},"Part1":{"$ref":limb},"C0":{"position":[k as f64,-2.,0.],"rotation_id":2}}}));
                }
            }
            if b % 13 == 5 {
                let rule = city.id();
                let other = city.parts[city.parts.len() - 1 - r.below(per)].clone();
                nodes.push(json!({"id":rule,"class_name":"NoCollisionConstraint","parent":"1:4","properties":{
                    "Part0":{"$ref":"1:6"},"Part1":{"$ref":other}}}));
            }
        }
        // Storage that streams in and out.
        for k in 0..per.max(8) {
            let node = city.part(&mut r, STORAGE, [0., 40., 0.], k);
            nodes.push(node);
        }
        city.store = rove_client_core::world::WorldStore::from_snapshot(&json!({"version":1,"sequence":10,"nodes":nodes})).unwrap();
        city
    }

    fn id(&mut self) -> String { self.next_id += 1; format!("2:{}", self.next_id) }

    fn part(&mut self, r: &mut Rng, parent: &str, origin: [f64;3], k: usize) -> serde_json::Value {
        let id = self.id();
        self.parts.push(id.clone());
        let pos = [origin[0] + r.range(-25., 25.), r.range(0., 30.), origin[2] + r.range(-25., 25.)];
        let size = [r.range(1., 14.), r.range(0.4, 5.), r.range(1., 14.)];
        let cf = json!({"$cframe":{"position":pos,"rotation":rotation(r)}});
        let pick = r.next();
        let mut props = json!({"Anchored":true,"CanCollide":r.next() < 0.85,"Size":{"$vector3":size},"CFrame":cf});
        let class = if pick < 0.45 { props["Shape"] = json!((k % 4) as f64); "Part" }
            else if pick < 0.55 { "WedgePart" } else if pick < 0.6 { "CornerWedgePart" }
            else if pick < 0.63 { props["Size"] = json!({"$vector3":[2,r.range(4.,20.),2]}); "TrussPart" }
            else if pick < 0.75 {
                props["PhysicalConfigData"] = json!({"$bytes_hex":self.hexes[k % 3]});
                props["Size"] = json!([size[0]*2., size[1], size[2]]);
                "MeshPart"
            } else { "Part" };
        if r.next() < 0.3 { props["Material"] = { let m = [256,272,288,1040,512][k % 5]; json!({"$enum":{"value":m}}) }; }
        if r.next() < 0.03 { props["AssemblyLinearVelocity"] = json!({"$vector3":[r.range(-10.,10.),0,0]}); }
        if r.next() < 0.02 { props["Anchored"] = json!(false); }
        json!({"id":id,"class_name":class,"parent":parent,"properties":props})
    }

    fn apply(&mut self, actions: Vec<serde_json::Value>) {
        let actions: Vec<_> = actions.into_iter().map(|mut a| { self.seq += 1; a["sequence"] = json!(self.seq); a }).collect();
        // Removed ids make later sets fail; the store refuses those whole
        // deltas, so apply one action at a time and skip the refused ones.
        for a in actions {
            let _ = self.store.apply_delta(&json!({"version":1,"delta":true,"sequence":a["sequence"],"actions":[a]}));
        }
    }

    /// Random changes, like a busy server's batches between two rebuilds.
    pub fn churn(&mut self, r: &mut Rng, n: usize) {
        let mut actions = Vec::new();
        for _ in 0..n {
            let id = self.parts[r.below(self.parts.len())].clone();
            let set = |key: &str, value: serde_json::Value| json!({"kind":"set","id":id,"fields":{(key):value}});
            let pick = r.next();
            actions.push(if pick < 0.35 {
                set("CFrame", json!({"$cframe":{"position":[r.range(-300.,300.),r.range(0.,30.),r.range(-300.,300.)],"rotation":rotation(r)}}))
            } else if pick < 0.45 {
                set("Size", json!({"$vector3":[r.range(1.,14.),r.range(0.4,5.),r.range(1.,14.)]}))
            } else if pick < 0.5 { set("Anchored", json!(r.next() < 0.8)) }
            else if pick < 0.55 { set("CanCollide", json!(r.next() < 0.7)) }
            else if pick < 0.6 { set("Material", { let m = [256,272,288,1040][r.below(4)]; json!({"$enum":{"value":m}}) }) }
            else if pick < 0.64 { set("AssemblyLinearVelocity", json!({"$vector3":[r.range(-9.,9.),0,r.range(-9.,9.)]})) }
            else if pick < 0.67 { set("Name", json!(format!("n{}", r.below(1000)))) }
            else if pick < 0.75 {
                // Stream: to storage, or into another model.
                let to = if r.next() < 0.4 { STORAGE.to_string() } else { self.containers[r.below(self.containers.len())].clone() };
                set("Parent", json!({"$ref":to}))
            } else if pick < 0.8 {
                let c = self.containers[1 + r.below(self.containers.len() - 1)].clone();
                let to = if r.next() < 0.5 { STORAGE } else { "1:4" };
                json!({"kind":"set","id":c,"fields":{"Parent":{"$ref":to}}})
            } else if pick < 0.86 {
                json!({"kind":"remove","id":id})
            } else if pick < 0.9 {
                set("PhysicalConfigData", json!({"$bytes_hex":self.hexes[r.below(3)]}))
            } else {
                let parent = self.containers[r.below(self.containers.len())].clone();
                let k = r.below(8);
                let node = self.part(r, &parent, [0.,0.,0.], k);
                json!({"kind":"create","node":node})
            });
        }
        self.apply(actions);
    }
}

/// Everything a rebuild hands to the prediction, in a comparable form.
#[derive(Debug, PartialEq)]
pub(super) struct Built {
    colliders: Vec<Collider>,
    keys: Vec<u64>,
    materials: Vec<u16>,
    motion: Vec<(u32, SurfaceMotion)>,
    parts: Vec<(String, u32, u64, bool, bool)>,
    meshes: Vec<(u32, [u64;3], std::ops::Range<u32>)>,
    components: Vec<(u32, u64)>,
    groups: Vec<u64>,
    members: Vec<(String, Vec<(u32, String)>)>,
    rotations: Vec<(u32, [u64;9])>,
    owner: Option<u64>,
}

pub(super) fn build(memo: &mut ColliderMemo, view: &rove_client_core::world::WorldView,
    parents: &HashMap<String, String>, focus: [f64;3]) -> (Arc<CollisionWorld>, Option<u64>) {
    let (surfaces, owner) = received_surfaces_near(view, parents, Some("1:3"), Some("1:6"), Some(0.), memo, Some(focus));
    (memo.finish_world(surfaces), owner)
}

pub(super) fn built(memo: &mut ColliderMemo, view: &rove_client_core::world::WorldView,
    parents: &HashMap<String, String>, focus: [f64;3]) -> Built {
    let (world, owner) = build(memo, view, parents, focus);
    let n = world.len() as u32;
    let mut motion: Vec<_> = memo.floor_motion.iter().map(|(&k, &v)| (k, v)).collect();
    motion.sort_by_key(|m| m.0);
    let mut parts: Vec<_> = memo.parts.iter().map(|(id, p)| (id.to_string(), p.floor_index,
        p.component as u64, p.welded_floor, p.inherits_motion)).collect();
    parts.sort();
    let mut meshes: Vec<_> = memo.mesh_floors.iter().map(|(&k, m)| (k, m.center.map(f64::to_bits), m.extra.clone())).collect();
    meshes.sort_by_key(|m| m.0);
    let mut members: Vec<_> = memo.floor_members.iter().map(|(id, hub)| (id.to_string(),
        hub.members.iter().map(|(i, id)| (*i, id.to_string())).collect())).collect();
    members.sort();
    let mut rotations: Vec<_> = memo.welded_rotations.iter().map(|(&k, r)| (k, r.map(f64::to_bits))).collect();
    rotations.sort_by_key(|r| r.0);
    Built {
        colliders: (0..n).map(|i| *world.collider(i)).collect(),
        keys: (0..n).map(|i| world.support_key(i)).collect(),
        materials: memo.floor_materials.clone(),
        motion,
        parts,
        meshes,
        components: memo.floor_components.iter().map(|&(i, c)| (i, c as u64)).collect(),
        groups: memo.floor_groups.clone(),
        members,
        rotations,
        owner,
    }
}

pub(super) fn digest(b: &Built) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for c in &b.colliders {
        (c.kind as u8, c.climbable).hash(&mut h);
        for v in c.center.iter().chain(&c.rotation).chain(&c.half) { v.to_bits().hash(&mut h); }
        let (lo, hi) = c.bounds();
        for v in lo.iter().chain(&hi) { v.to_bits().hash(&mut h); }
    }
    b.keys.hash(&mut h);
    b.materials.hash(&mut h);
    for (k, m) in &b.motion { k.hash(&mut h); for v in m.linear.iter().chain(&m.spin).chain(&m.center) { v.to_bits().hash(&mut h); } }
    b.parts.hash(&mut h);
    b.meshes.hash(&mut h);
    b.components.hash(&mut h);
    b.groups.hash(&mut h);
    b.members.hash(&mut h);
    b.rotations.hash(&mut h);
    b.owner.hash(&mut h);
    h.finish()
}

#[test]
fn kept_collider_memo_builds_the_fresh_world_over_random_changes() {
    let parents = city_parents();
    let mut total = 0u64;
    for seed in 1..=4u64 {
        let mut city = City::new(seed, 40, 12);
        let mut r = Rng(seed.wrapping_mul(0xa24baed4963ee407) | 1);
        let mut kept = ColliderMemo::default();
        for step in 0..30 {
            if step > 0 { let n = 1 + r.below(if step % 5 == 0 { 120 } else { 25 }); city.churn(&mut r, n); }
            let view = city.store.view();
            let focus = [r.range(-60.,60.), 5., r.range(-60.,60.)];
            let a = built(&mut kept, &view, &parents, focus);
            let b = built(&mut ColliderMemo::default(), &view, &parents, focus);
            assert_eq!(a.colliders.len(), b.colliders.len(), "seed {seed} step {step}");
            for i in 0..a.colliders.len() { assert_eq!(a.colliders[i], b.colliders[i], "seed {seed} step {step} collider {i}"); }
            assert_eq!(a, b, "seed {seed} step {step}");
            total = total.rotate_left(5) ^ digest(&a);
        }
    }
    // The same city, changes and builds give this digest before and after a
    // change to the rebuild (recorded on 6ea1a6aa7).
    println!("COLLIDER_REBUILD_DIGEST {total:016x}");
}

/// A Brookhaven-sized rebuild: about 60k collidable parts and 1.4x as many
/// instances, a few hundred changes between rebuilds.
/// `cargo test ... --lib collider_rebuild_bench -- --ignored --nocapture`
#[test]
#[ignore]
fn collider_rebuild_bench() {
    let parents = city_parents();
    let blocks: usize = std::env::var("CITY_BLOCKS").ok().and_then(|v| v.parse().ok()).unwrap_or(1250);
    let mut city = City::new(9, blocks, 12);
    let mut r = Rng(77);
    let mut kept = ColliderMemo::default();
    let view = city.store.view();
    let first = build(&mut kept, &view, &parents, [0.,5.,0.]).0.len();
    drop(view);
    let rounds: usize = std::env::var("CITY_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(40);
    let mut scan = std::time::Duration::ZERO;
    let mut finish = std::time::Duration::ZERO;
    let mut h = 0u64;
    for _ in 0..rounds {
        city.churn(&mut r, 200);
        let view = city.store.view();
        let t = std::time::Instant::now();
        let (surfaces, _) = received_surfaces_near(&view, &parents, Some("1:3"), Some("1:6"), Some(0.), &mut kept, Some([0.,5.,0.]));
        let t1 = std::time::Instant::now();
        let world = kept.finish_world(surfaces);
        let t2 = std::time::Instant::now();
        scan += t1 - t; finish += t2 - t1;
        h = h.rotate_left(3) ^ world.len() as u64;
    }
    let n = view_count(&city.store);
    println!("COLLIDER_BENCH instances={n} colliders_first={first} rounds={rounds} scan_ms={:.3} finish_ms={:.3} total_ms={:.3} h={h:x}",
        scan.as_secs_f64()*1e3/rounds as f64, finish.as_secs_f64()*1e3/rounds as f64,
        (scan+finish).as_secs_f64()*1e3/rounds as f64);
}

fn view_count(store: &rove_client_core::world::WorldStore) -> usize {
    let mut n = 0;
    store.view().for_each_node(|_| n += 1);
    n
}
