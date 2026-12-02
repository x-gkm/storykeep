//! Boxes are solid on the table: each takes up its footprint (an oriented rectangle on
//! the tabletop, x/z) and no two may overlap. Used while moving and turning a box and by
//! the automatic layout ([`crate::boxes`]).

use bevy::math::Vec2;
use storykeep_shared::{BoxDims, BoxPlacement};

/// Room kept around every box, so neighbours never touch and a turn knob (just off the
/// front right corner) stays reachable beside the next box.
const CLEARANCE: f32 = 0.075;

/// Tolerance in metres: footprints that overlap by less than this don't count, and
/// pushing a box out leaves it this far clear.
const EPS: f32 = 1e-3;

/// A box's footprint on the table.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Footprint {
    pub center: Vec2,
    /// Half width (along the box's x) and half depth (along its z), clearance included.
    half: Vec2,
    /// The box's x and z axes on the table (x, z), as `Quat::from_rotation_y` turns them.
    ax: Vec2,
    az: Vec2,
}

impl Footprint {
    pub fn new(dims: BoxDims, p: BoxPlacement) -> Self {
        let (s, c) = p.rotation.sin_cos();
        let pad = BoxDims::OVERHANG + CLEARANCE;
        Self {
            center: Vec2::new(p.x, p.z),
            half: Vec2::new(dims.width * 0.5 + pad, dims.depth * 0.5 + pad),
            ax: Vec2::new(c, -s),
            az: Vec2::new(s, c),
        }
    }

    /// Half its extent along unit axis `n`.
    fn radius(&self, n: Vec2) -> f32 {
        self.half.x * self.ax.dot(n).abs() + self.half.y * self.az.dot(n).abs()
    }

    /// The shortest move of `self` out of `other` (separating axis test), or `None`
    /// when they don't overlap.
    pub fn push_out(&self, other: &Footprint) -> Option<Vec2> {
        let d = self.center - other.center;
        let mut best: Option<(f32, Vec2)> = None;
        for n in [self.ax, self.az, other.ax, other.az] {
            let along = d.dot(n);
            let overlap = self.radius(n) + other.radius(n) - along.abs();
            if overlap <= EPS {
                return None;
            }
            if best.is_none_or(|(o, _)| overlap < o) {
                let dir = if along < 0.0 { -n } else { n };
                best = Some((overlap, dir));
            }
        }
        best.map(|(o, dir)| dir * (o + EPS))
    }

    pub fn overlaps(&self, other: &Footprint) -> bool {
        self.push_out(other).is_some()
    }

    fn at(self, center: Vec2) -> Self {
        Self { center, ..self }
    }
}

/// Whether `fp` is clear of all `others`.
pub fn is_free(fp: &Footprint, others: &[Footprint]) -> bool {
    others.iter().all(|o| !fp.overlaps(o))
}

/// `fp` slid out of whatever it overlaps (the nearest way out of each, a few rounds for
/// boxes pushing it back into one another): where it can stand, if that settles.
pub fn slide_free(fp: Footprint, others: &[Footprint]) -> Option<Vec2> {
    let mut at = fp;
    for _ in 0..8 {
        let mut moved = false;
        for o in others {
            if let Some(v) = at.push_out(o) {
                at.center += v;
                moved = true;
            }
        }
        if !moved {
            return Some(at.center);
        }
    }
    is_free(&at, others).then_some(at.center)
}

/// The free spot nearest to `fp` (sliding it out, else searching rings around it),
/// within `limit` of the table's middle.
pub fn nearest_free(fp: Footprint, others: &[Footprint], limit: f32) -> Vec2 {
    if is_free(&fp, others) {
        return fp.center;
    }
    if let Some(at) = slide_free(fp, others)
        && at.length() <= limit
    {
        return at;
    }
    const STEP: f32 = 0.2;
    for ring in 1..=(2.0 * limit / STEP) as i32 {
        let r = ring as f32 * STEP;
        // The innermost ring with a free point wins; on it, the point nearest the table's
        // middle, to keep the table together.
        let count = (ring * 8).max(8);
        let mut best: Option<Vec2> = None;
        for i in 0..count {
            let a = i as f32 / count as f32 * std::f32::consts::TAU;
            let at = fp.center + Vec2::new(a.cos(), a.sin()) * r;
            if at.length() <= limit
                && is_free(&fp.at(at), others)
                && best.is_none_or(|b| at.length() < b.length())
            {
                best = Some(at);
            }
        }
        if let Some(at) = best {
            return at;
        }
    }
    fp.center
}
