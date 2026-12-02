//! The faces of a box that items can lie or hang on ([`ItemSurface`]): the floor, the
//! four inner walls, and the underside and top of the lid.
//!
//! Each face is a flat rectangle with a frame in the box's own space (the `BoxBody`
//! entity, which is where the model's origin is). Cards are posed in the frame's
//! local x/z plane with +y out of the face, the same way they lie on the floor: x runs
//! across the face, z down it (towards the front on the floor and the lid's top).
//!
//! The walls meet in rounded corners: a card reaching into one stands a little further
//! in, as far out as the card's own width allows (see [`Face::at`]).

use bevy::prelude::*;
use storykeep_shared::{BoxDims, BoxStyle, ItemSurface};

use crate::model::{interior, lid_rotation};

/// A face of a box, in box space.
#[derive(Clone, Copy, Debug)]
pub struct Face {
    /// Card space → box space for a card in the middle of the face.
    pub frame: Transform,
    /// Usable width (along local x) and height (along local z).
    pub area: Vec2,
}

impl Face {
    /// The face `surface` of a box of `style` whose lid is `lid` open
    /// (0..=1). For walls `extent` is how far along the wall a card reaches from the
    /// face's middle (box units): it decides how close the card can get to a rounded
    /// corner. `0.0` gives the plane deepest in the wall.
    pub fn at(style: BoxStyle, surface: ItemSurface, lid: f32, extent: f32) -> Self {
        let d = style.dims();
        let floor = interior(style);
        let wall_mid = BoxDims::WALL + (BoxDims::HEIGHT - BoxDims::WALL) * 0.5;
        let wall_height = (BoxDims::HEIGHT - BoxDims::WALL) * 0.9;
        // Card x → `u`, card y → `n` (out of the face), card z → `v`.
        let basis = |u: Vec3, n: Vec3, v: Vec3| Quat::from_mat3(&Mat3::from_cols(u, n, v));
        let hinge =
            Transform::from_xyz(0.0, d.height, -d.depth * 0.5).with_rotation(lid_rotation(lid));
        let (frame, area) = match surface {
            ItemSurface::Floor => (Transform::from_xyz(0.0, BoxDims::WALL, 0.0), floor),
            ItemSurface::Back | ItemSurface::Front => {
                let reach = wall_reach(Axis::Z, extent);
                let (z, u, n) = if surface == ItemSurface::Back {
                    (-reach, Vec3::X, Vec3::Z)
                } else {
                    (reach, Vec3::NEG_X, Vec3::NEG_Z)
                };
                (
                    Transform::from_xyz(0.0, wall_mid, z).with_rotation(basis(u, n, Vec3::NEG_Y)),
                    Vec2::new(floor.x, wall_height),
                )
            }
            ItemSurface::Left | ItemSurface::Right => {
                let reach = wall_reach(Axis::X, extent);
                let (x, u, n) = if surface == ItemSurface::Left {
                    (-reach, Vec3::NEG_Z, Vec3::X)
                } else {
                    (reach, Vec3::Z, Vec3::NEG_X)
                };
                (
                    Transform::from_xyz(x, wall_mid, 0.0).with_rotation(basis(u, n, Vec3::NEG_Y)),
                    Vec2::new(floor.y, wall_height),
                )
            }
            ItemSurface::LidInside => {
                // Facing down when shut: open, the lid's front edge is its top.
                let local = Transform::from_xyz(0.0, -0.002, d.depth * 0.5).with_rotation(basis(
                    Vec3::X,
                    Vec3::NEG_Y,
                    Vec3::NEG_Z,
                ));
                (hinge * local, floor)
            }
            ItemSurface::LidTop => {
                let local = Transform::from_xyz(0.0, d.lid_height, d.depth * 0.5);
                (hinge * local, floor * lid_top_fit(style))
            }
        };
        Self { frame, area }
    }
}

/// Part of the lid's top flat enough to put something on (fraction of the floor size).
fn lid_top_fit(style: BoxStyle) -> Vec2 {
    match style {
        BoxStyle::Classic => Vec2::ONE,
        // The ridge of the peaked lid is flat across half its size.
        BoxStyle::Peaked => Vec2::splat(0.5),
        // The barrel curves front to back.
        BoxStyle::Chest => Vec2::new(1.0, 0.35),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    /// The left and right walls (perpendicular to x).
    X,
    /// The back and front walls.
    Z,
}

/// Distance from the middle of a box to the inside of its wall across
/// `axis`, at `along` off-centre along that wall: how far out a flat card that reaches
/// `along` can go. Mirrors the footprints of the box models (wall thickness
/// `BoxDims::WALL`): every style stands on the same rectangle with rounded corners
/// (radius 0.09 outside).
fn wall_reach(axis: Axis, along: f32) -> f32 {
    let wall = BoxDims::WALL;
    let (hw, hd) = (BoxDims::WIDTH * 0.5, BoxDims::DEPTH * 0.5);
    // (half size across `axis`, half size along the wall)
    let swap = |x: f32, z: f32| if axis == Axis::X { (x, z) } else { (z, x) };
    let e = along.abs();
    let r = 0.09 - wall;
    let (across, len) = swap(hw - wall, hd - wall);
    let straight = len - r;
    let reach = if e <= straight {
        across
    } else {
        let k = (e - straight).min(r);
        across - r + (r * r - k * k).sqrt()
    };
    // Never closer to the middle than a third of the way out.
    let (across, _) = swap(hw, hd);
    reach.max(across * 0.33)
}
