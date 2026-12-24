//! The distance subalgorithm reads only what it must: a subset whose squared
//! length is surely past the best one so far is not measured, and a column's
//! edge is not measured when its residual is surely large enough. Both must
//! leave every answer as it was, to the bit; the reference below is the code
//! as it stood before (every subset and every edge measured with `hypot`).

use super::*;

fn reference_cast_weights(simplex: &CastSimplex, indices: &[usize]) -> Option<[f64; 4]> {
    let count = indices.len();
    let origin = simplex.vertices[indices[0]].delta;
    let mut basis = [[0.; 3]; 3];
    let mut upper = [[0.; 3]; 3];
    let mut rhs = [0.; 3];
    let mut weights = [0.; 4];
    for col in 0..count.saturating_sub(1) {
        let edge = sub3(simplex.vertices[indices[col + 1]].delta, origin);
        let mut residual = edge;
        for row in 0..col {
            upper[row][col] = dot3(basis[row], residual);
            residual = sub3(residual, scale3(basis[row], upper[row][col]))
        }
        upper[col][col] = length3(residual);
        if upper[col][col] <= length3(edge) * 1e-14 {
            return None;
        }
        basis[col] = scale3(residual, 1. / upper[col][col]);
        rhs[col] = -dot3(basis[col], origin)
    }
    weights[0] = 1.;
    for row in (0..count.saturating_sub(1)).rev() {
        let mut value = rhs[row];
        for col in row + 1..count.saturating_sub(1) {
            value -= upper[row][col] * weights[col + 1]
        }
        weights[row + 1] = value / upper[row][row];
        weights[0] -= weights[row + 1]
    }
    if weights[..count].iter().any(|w| *w < -1e-12) {
        return None;
    }
    let mut total = 0.;
    for w in &mut weights[..count] {
        *w = w.max(0.);
        total += *w;
    }
    if total == 0. {
        return None;
    }
    for w in &mut weights[..count] {
        *w /= total
    }
    Some(weights)
}

fn reference_reduce_simplex(simplex: &mut CastSimplex) -> CastWitness {
    let mut best = CastWitness { delta: [0.; 3], target: [0.; 3], distance: f64::INFINITY };
    let original = *simplex;
    let mut reduced = CastSimplex { vertices: [CastVertex::default(); 4], count: 0 };
    for mask in 1..(1 << original.count) {
        let mut ids_buf = [0usize; 4];
        let mut id_len = 0usize;
        for i in 0..original.count {
            if mask & (1 << i) != 0 {
                ids_buf[id_len] = i;
                id_len += 1;
            }
        }
        let ids = &ids_buf[..id_len];
        let Some(weights) = reference_cast_weights(&original, ids) else { continue };
        let mut delta = [0.; 3];
        let mut target = [0.; 3];
        for (i, id) in ids.iter().enumerate() {
            delta = add3(delta, scale3(original.vertices[*id].delta, weights[i]));
            target = add3(target, scale3(original.vertices[*id].target, weights[i]))
        }
        let distance = length3(delta);
        if distance >= best.distance {
            continue;
        }
        best = CastWitness { delta, target, distance };
        reduced.count = 0;
        for (i, id) in ids.iter().enumerate() {
            if weights[i] > 0. {
                reduced.vertices[reduced.count] = original.vertices[*id];
                reduced.count += 1
            }
        }
    }
    *simplex = reduced;
    best
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn signed(&mut self) -> f64 {
        2. * self.unit() - 1.
    }
    fn vector(&mut self, scale: f64) -> [f64; 3] {
        [self.signed() * scale, self.signed() * scale, self.signed() * scale]
    }
}

fn bits(v: [f64; 3]) -> [u64; 3] {
    v.map(f64::to_bits)
}

/// Simplices of every size around the origin: general, with repeated,
/// collinear and coplanar vertices, symmetric about the origin (ties between
/// subsets), straddling it, at scales from 1e-9 to 1e9 and a few far outside
/// them, and with an infinite or not-a-number coordinate.
fn simplices(rng: &mut Rng) -> CastSimplex {
    let count = 1 + (rng.next() % 4) as usize;
    let scale = match rng.next() % 9 {
        0 => 1e-9,
        1 => 1e-3,
        2..=4 => 1.,
        5 => 1e3,
        6 => 1e9,
        7 => 1e-150,
        _ => 1e150,
    };
    let mut vertices = [CastVertex::default(); 4];
    for v in &mut vertices[..count] {
        v.delta = rng.vector(scale);
        v.target = rng.vector(scale);
    }
    let shift = rng.vector(scale);
    match rng.next() % 12 {
        // A repeated vertex.
        0 if count > 1 => vertices[count - 1].delta = vertices[0].delta,
        // Collinear.
        1 if count > 2 => {
            let t = rng.signed();
            vertices[2].delta = add3(vertices[0].delta, scale3(sub3(vertices[1].delta, vertices[0].delta), t));
        }
        // Coplanar.
        2 if count > 3 => {
            let (s, t) = (rng.signed(), rng.signed());
            vertices[3].delta = add3(
                vertices[0].delta,
                add3(
                    scale3(sub3(vertices[1].delta, vertices[0].delta), s),
                    scale3(sub3(vertices[2].delta, vertices[0].delta), t),
                ),
            );
        }
        // Mirror images: equal distances from the origin.
        3 if count > 1 => vertices[1].delta = scale3(vertices[0].delta, -1.),
        4 if count > 3 => {
            vertices[1].delta = [-vertices[0].delta[0], vertices[0].delta[1], vertices[0].delta[2]];
            vertices[2].delta = [vertices[0].delta[0], -vertices[0].delta[1], vertices[0].delta[2]];
            vertices[3].delta = [-vertices[0].delta[0], -vertices[0].delta[1], vertices[0].delta[2]];
        }
        // All on one side of the origin, far out: the closest is a face.
        5 => {
            for v in &mut vertices[..count] {
                v.delta = add3(v.delta, scale3(shift, 4.));
            }
        }
        // Nearly touching the origin.
        6 => vertices[0].delta = scale3(vertices[0].delta, 1e-12),
        // Exactly on it.
        7 => vertices[0].delta = [0.; 3],
        // Axis-aligned (exact squares).
        8 => {
            for v in &mut vertices[..count] {
                v.delta = v.delta.map(|x| (x / scale * 8.).round() * scale / 8.);
            }
        }
        9 if rng.next().is_multiple_of(50) => vertices[0].delta[1] = f64::INFINITY,
        10 if rng.next().is_multiple_of(50) => vertices[count - 1].delta[2] = f64::NAN,
        _ => {}
    }
    CastSimplex { vertices, count }
}

#[test]
fn the_shortcuts_change_no_answer_of_the_distance_subalgorithm() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut measured = 0;
    for case in 0..400_000 {
        let simplex = simplices(&mut rng);
        // Every subset's weights.
        for mask in 1..(1u32 << simplex.count) {
            let ids: Vec<usize> = (0..simplex.count).filter(|i| mask & (1 << i) != 0).collect();
            let new = cast_weights(&simplex, &ids).map(|w| w.map(f64::to_bits));
            let old = reference_cast_weights(&simplex, &ids).map(|w| w.map(f64::to_bits));
            assert_eq!(new, old, "case {case} subset {ids:?}");
        }
        let (mut a, mut b) = (simplex, simplex);
        let new = reduce_simplex(&mut a);
        let old = reference_reduce_simplex(&mut b);
        assert_eq!(new.distance.to_bits(), old.distance.to_bits(), "case {case}");
        assert_eq!(bits(new.delta), bits(old.delta), "case {case}");
        assert_eq!(bits(new.target), bits(old.target), "case {case}");
        assert_eq!(a.count, b.count, "case {case}");
        for i in 0..a.count {
            assert_eq!(bits(a.vertices[i].delta), bits(b.vertices[i].delta), "case {case} vertex {i}");
            assert_eq!(bits(a.vertices[i].target), bits(b.vertices[i].target), "case {case} vertex {i}");
        }
        measured += usize::from(old.distance.is_finite());
    }
    assert!(measured > 300_000, "{measured}");
}

#[test]
fn surely_longer_and_shorter_never_err_at_the_edge() {
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    for _ in 0..200_000 {
        let scale = 10f64.powi((rng.next() % 40) as i32 - 20);
        let a = rng.vector(scale);
        let length = length3(a);
        let mut limit = length;
        for step in 0..64 {
            // The neighbouring floats on either side, then farther out.
            for limit in [limit, length - (limit - length)] {
                if surely_longer(a, limit) {
                    assert!(length > limit, "{a:?} {limit} {step}");
                }
                if surely_shorter(a, limit) {
                    assert!(length < limit, "{a:?} {limit} {step}");
                }
            }
            limit = if step < 16 { limit.next_up() } else { length + (limit - length) * 2. };
        }
        // Far from the edge the shortcut answers.
        if (1e-90..1e90).contains(&length) {
            assert!(surely_longer(a, length * 0.999));
            assert!(surely_shorter(a, length * 1.001));
        }
    }
    assert!(!surely_longer([f64::NAN; 3], 1.) && !surely_shorter([f64::NAN; 3], 1.));
    assert!(!surely_longer([1.; 3], f64::NAN) && !surely_shorter([1.; 3], f64::INFINITY));
    assert!(surely_longer([f64::INFINITY, 0., 0.], 1.) && !surely_shorter([f64::INFINITY, 0., 0.], 1e100));
}
