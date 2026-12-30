//! Surface textures, generated at startup (no files to download): wood and metal for the
//! boxes, velvet for their insides, woven cloth for the table. Each is a seamless tile
//! with a colour that multiplies the material's own, a normal map worked out from a
//! height, and a roughness.

use bevy::asset::RenderAssetUsages;
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::mesh::VertexAttributeValues;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

/// Metres one tile of the box textures covers ([`project_uvs`]).
const TILE: f32 = 0.72;
/// Boards in a tile of wood: 12 cm each, three to a box's wall.
const BOARDS: u32 = 6;
const SIZE: usize = 512;

/// The maps of one surface.
#[derive(Clone, Default)]
pub struct Surface {
    pub color: Handle<Image>,
    pub normal: Handle<Image>,
    /// Roughness (green) and metalness (blue), as glTF has them.
    pub rough: Handle<Image>,
}

impl Surface {
    pub fn put_on(&self, m: &mut StandardMaterial) {
        m.base_color_texture = Some(self.color.clone());
        m.normal_map_texture = Some(self.normal.clone());
        m.metallic_roughness_texture = Some(self.rough.clone());
    }

    pub fn is_on(&self, m: &StandardMaterial) -> bool {
        m.base_color_texture.as_ref() == Some(&self.color)
    }
}

#[derive(Resource)]
pub struct Surfaces {
    pub wood: Surface,
    pub metal: Surface,
    pub felt: Surface,
}

impl Surfaces {
    /// What a box with this material is made of: bare and not metallic is wood; metal,
    /// and anything lacquered or enamelled, is a tin.
    pub fn of(&self, m: &StandardMaterial) -> &Surface {
        if m.metallic < 0.3 && m.clearcoat < 0.3 {
            &self.wood
        } else {
            &self.metal
        }
    }
}

impl FromWorld for Surfaces {
    fn from_world(world: &mut World) -> Self {
        let mut images = world.resource_mut::<Assets<Image>>();
        Self {
            wood: surface(&mut images, SIZE * 2, 1.5, wood),
            metal: surface(&mut images, SIZE, 0.5, metal),
            felt: surface(&mut images, SIZE, 1.0, felt),
        }
    }
}

// ---------------------------------------------------------------------------------------
// Noise
// ---------------------------------------------------------------------------------------

fn hash(x: u32, y: u32, seed: u32) -> f32 {
    let mut h = x.wrapping_mul(0x9E37_79B9) ^ y.wrapping_mul(0x85EB_CA6B) ^ seed.wrapping_mul(0xC2B2_AE35);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    (h & 0xFFFF) as f32 / 65535.0
}

/// Smooth noise in 0..=1 with `nx` × `ny` cells to the tile, seamless at its edges.
fn noise(u: f32, v: f32, nx: u32, ny: u32, seed: u32) -> f32 {
    let (x, y) = (u.rem_euclid(1.0) * nx as f32, v.rem_euclid(1.0) * ny as f32);
    let (ix, iy) = (x as u32, y as u32);
    let smooth = |t: f32| t * t * (3.0 - 2.0 * t);
    let (fx, fy) = (smooth(x.fract()), smooth(y.fract()));
    let at = |dx: u32, dy: u32| hash((ix + dx) % nx, (iy + dy) % ny, seed);
    let top = at(0, 0) + (at(1, 0) - at(0, 0)) * fx;
    let bottom = at(0, 1) + (at(1, 1) - at(0, 1)) * fx;
    top + (bottom - top) * fy
}

/// A few octaves of [`noise`], in 0..=1.
fn fbm(u: f32, v: f32, nx: u32, ny: u32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut total, mut weight) = (0.0, 0.0, 1.0);
    for o in 0..octaves {
        sum += weight * noise(u, v, nx << o, ny << o, seed + o);
        total += weight;
        weight *= 0.5;
    }
    sum / total
}

// ---------------------------------------------------------------------------------------
// Surfaces
// ---------------------------------------------------------------------------------------

/// One point of a surface.
struct Texel {
    color: Vec3,
    /// In texels.
    height: f32,
    roughness: f32,
}

/// Oiled boards with the grain running along U.
fn wood(u: f32, v: f32) -> Texel {
    let row = v.rem_euclid(1.0) * BOARDS as f32;
    let board = row as u32;
    let across = row.fract();
    let seed = 100 + board * 17;
    // A board and a half in three has a knot, which the grain flows around.
    let has_knot = hash(board, 5, 7) < 0.55;
    let (ku, kv) = (hash(board, 3, 7), 0.3 + 0.4 * hash(board, 4, 7));
    let along = (u - ku + 0.5).rem_euclid(1.0) - 0.5;
    let away = Vec2::new(along * BOARDS as f32 * 0.55, across - kv).length();
    let knot = if has_knot { (-away * away * 42.0).exp() } else { 0.0 };
    // Growth rings cut lengthwise: stripes that wander, wide here and narrow there.
    let wander = fbm(u, v, 2, BOARDS, 4, seed);
    let rings = across * 3.2 + wander * 5.5 + knot * 2.6 + hash(board, 1, 7) * 5.0;
    let phase = rings.fract();
    // Pale early wood darkening slowly, then a sharp edge back.
    let late = phase.powi(3) * (1.0 - ((phase - 0.93) / 0.07).clamp(0.0, 1.0));
    // Fibres, and pores: short thin dashes.
    let fibre = fbm(u, v, 9, 256, 2, seed + 5);
    let pore = (noise(u, v, 48, 400, seed + 9) - 0.78).max(0.0) * 4.0;
    // Blotches where the wood took more oil, and hands darkened it.
    let blotch = fbm(u, v, 3, 5, 3, 140);
    let edge = across.min(1.0 - across) * TILE / BOARDS as f32;
    let gap = (1.0 - edge / 0.0022).clamp(0.0, 1.0);

    let shade = (0.84 + 0.16 * hash(board, 2, 7))
        * (1.0 - 0.34 * late)
        * (0.86 + 0.2 * fibre)
        * (0.82 + 0.3 * blotch)
        * (1.0 - 0.35 * pore)
        * (1.0 - 0.55 * knot * knot)
        * (1.0 - 0.75 * gap);
    // Darker grain is also redder.
    let c = shade.clamp(0.0, 1.0);
    Texel {
        // (Less yellow than the boards are pale: oil and years.)
        color: Vec3::new(0.84 * c.powf(0.8), 0.86 * c, 0.92 * c.powf(1.2)),
        height: 0.5 * fibre - 0.35 * late - 0.8 * pore - 5.0 * gap * gap,
        roughness: (0.66 + 0.22 * fibre + 0.25 * pore + 0.14 * (1.0 - blotch) + 0.2 * gap).min(1.0),
    }
}

/// How strongly a point is scratched: a few dozen short straight strokes, each fading out
/// towards its ends.
fn scratches(u: f32, v: f32) -> f32 {
    let mut most: f32 = 0.0;
    for i in 0..46 {
        let h = |k: u32| hash(i, k, 61);
        let near = |d: f32| (d + 0.5).rem_euclid(1.0) - 0.5;
        let p = Vec2::new(near(u - h(0)), near(v - h(1)));
        // Mostly along the brushing.
        let dir = Vec2::from_angle((h(2) - 0.5) * if h(5) < 0.7 { 0.7 } else { 3.0 });
        let long = 0.02 + 0.09 * h(3) * h(3);
        let t = p.dot(dir) / long;
        if t.abs() < 1.0 {
            let off = p.perp_dot(dir).abs() * SIZE as f32;
            most = most.max((1.0 - off * 0.9).max(0.0) * (1.0 - t * t) * (0.4 + 0.6 * h(4)));
        }
    }
    most
}

/// Old tin: finely brushed along U, dulled by hands, with scratches and small dents.
fn metal(u: f32, v: f32) -> Texel {
    let brush = 0.5 * noise(u, v, 4, 256, 40) + 0.3 * noise(u, v, 9, 210, 41)
        + 0.2 * noise(u, v, 24, 256, 42);
    // Clouds of tarnish, sharper where they end.
    let cloud = fbm(u, v, 3, 3, 5, 50);
    let tarnish = ((cloud - 0.45) * 3.0).clamp(0.0, 1.0);
    let speck = (noise(u, v, 90, 90, 55) - 0.86).max(0.0) * 5.0 * tarnish;
    let scratch = scratches(u, v);
    let dents = fbm(u, v, 4, 4, 2, 70);
    let c = (0.9 + 0.07 * brush - 0.17 * tarnish - 0.25 * speck + 0.12 * scratch).clamp(0.0, 1.0);
    Texel {
        // Tarnish is a little brown.
        color: Vec3::new(c, c * (1.0 - 0.03 * tarnish), c * (1.0 - 0.09 * tarnish)),
        height: 0.4 * brush + 7.0 * dents - 0.9 * scratch - 0.5 * speck,
        roughness: (0.55 + 0.16 * brush + 0.32 * tarnish - 0.12 * scratch).clamp(0.3, 1.0),
    }
}

/// Plain velvet: a fine nap, brushed this way and that so that it catches the light in soft
/// patches.
fn felt(u: f32, v: f32) -> Texel {
    let nap = 0.6 * noise(u, v, 200, 200, 80) + 0.4 * noise(u, v, 140, 70, 81);
    let brushed = fbm(u, v, 3, 3, 4, 82);
    let sheen = ((brushed - 0.35) * 2.2).clamp(0.0, 1.0);
    Texel {
        color: Vec3::splat(0.56 + 0.14 * nap + 0.26 * sheen),
        height: 0.9 * nap + 5.0 * brushed,
        roughness: 1.0,
    }
}

fn surface(
    images: &mut Assets<Image>,
    size: usize,
    bump: f32,
    f: impl Fn(f32, f32) -> Texel,
) -> Surface {
    let mut color = Vec::with_capacity(size * size * 4);
    let mut rough = Vec::with_capacity(size * size * 4);
    let mut height = Vec::with_capacity(size * size);
    for y in 0..size {
        for x in 0..size {
            let t = f(x as f32 / size as f32, y as f32 / size as f32);
            let c = (t.color.clamp(Vec3::ZERO, Vec3::ONE) * 255.0).round();
            color.extend([c.x as u8, c.y as u8, c.z as u8, 255]);
            rough.extend([255, (t.roughness * 255.0) as u8, 255, 255]);
            height.push(t.height);
        }
    }
    Surface {
        color: images.add(tile_image(size, color, true)),
        normal: images.add(tile_image(size, normals(size, &height, bump), false)),
        rough: images.add(tile_image(size, rough, false)),
    }
}

/// Makes the drawn cloth look used: colours faded towards each other, thread by thread
/// lighter and darker, with worn patches.
pub fn wear_cloth(size: usize, rgba: &mut [u8]) {
    for (i, p) in rgba.chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % size, i / size);
        let (u, v) = (x as f32 / size as f32, y as f32 / size as f32);
        let grey = 0.4 * p[0] as f32 + 0.45 * p[1] as f32 + 0.15 * p[2] as f32;
        let worn = fbm(u, v, 5, 5, 4, 95);
        let thread = 0.5 * hash(x as u32, (y / 6) as u32, 96) + 0.5 * hash((x / 6) as u32, y as u32, 97);
        let shade = (0.72 + 0.55 * worn) * (0.74 + 0.52 * thread);
        for c in &mut p[..3] {
            let faded = *c as f32 + (grey * 1.25 - *c as f32) * 0.28;
            *c = (faded * shade).clamp(0.0, 255.0) as u8;
        }
    }
}

/// The table cloth's normal map: threads over and under each other, and the embroidery
/// (whatever is lighter than the ground of the picture `rgba`) standing out from it.
pub fn cloth_normals(size: usize, rgba: &[u8]) -> Image {
    /// Threads across the tile, each way.
    const THREADS: f32 = 160.0;
    let light: Vec<f32> = rgba
        .chunks_exact(4)
        .map(|p| (p[0].max(p[1]) as f32 / 255.0 - 0.18).clamp(0.0, 0.35))
        .collect();
    let mut height = Vec::with_capacity(size * size);
    for y in 0..size {
        for x in 0..size {
            let (u, v) = (x as f32 / size as f32, y as f32 / size as f32);
            let (a, b) = (u * THREADS, v * THREADS);
            let round = |t: f32| (std::f32::consts::PI * t.fract()).sin();
            let over = (a as u32 + b as u32).is_multiple_of(2);
            let weave = if over { round(a) } else { round(b) };
            let folds = fbm(u, v, 3, 3, 3, 90);
            height.push(0.9 * weave + 9.0 * light[y * size + x] + 34.0 * folds);
        }
    }
    tile_image(size, normals(size, &height, 1.0), false)
}

/// A normal map (tangent along +U, bitangent along +V) from heights in texels.
fn normals(size: usize, height: &[f32], bump: f32) -> Vec<u8> {
    let at = |x: usize, y: usize| height[(y % size) * size + x % size];
    let mut out = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        for x in 0..size {
            let du = at(x + 1, y) - at(x + size - 1, y);
            let dv = at(x, y + 1) - at(x, y + size - 1);
            let n = Vec3::new(-du * 0.5 * bump, -dv * 0.5 * bump, 1.0).normalize();
            let n = ((n * 0.5 + 0.5) * 255.0).round();
            out.extend([n.x as u8, n.y as u8, n.z as u8, 255]);
        }
    }
    out
}

/// A repeating RGBA image with all its mip levels: without them fine grain far away
/// flickers.
pub fn tile_image(size: usize, rgba: Vec<u8>, srgb: bool) -> Image {
    let mut data = rgba;
    let (mut start, mut n, mut levels) = (0, size, 1);
    while n > 1 {
        let half = n / 2;
        for y in 0..half {
            for x in 0..half {
                for c in 0..4 {
                    let at = |dx: usize, dy: usize| {
                        data[start + ((2 * y + dy) * n + 2 * x + dx) * 4 + c] as u32
                    };
                    let sum = at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1);
                    data.push((sum / 4) as u8);
                }
            }
        }
        start += n * n * 4;
        n = half;
        levels += 1;
    }
    let mut image = Image::new_uninit(
        Extent3d {
            width: size as u32,
            height: size as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        if srgb {
            TextureFormat::Rgba8UnormSrgb
        } else {
            TextureFormat::Rgba8Unorm
        },
        RenderAssetUsages::RENDER_WORLD,
    );
    image.data = Some(data);
    image.texture_descriptor.mip_level_count = levels;
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        mipmap_filter: ImageFilterMode::Linear,
        anisotropy_clamp: 8,
        ..ImageSamplerDescriptor::linear()
    });
    image
}

/// A soft dark patch for under a box: opaque in the middle, gone at the edge.
pub fn contact_shadow() -> Image {
    const N: usize = 64;
    let mut data = Vec::with_capacity(N * N * 4);
    for y in 0..N {
        for x in 0..N {
            // How far outside the middle (the box's own footprint), 1 at the edge.
            let out = |i: usize| {
                let d = ((i as f32 + 0.5) / N as f32 - 0.5).abs() * 2.0;
                ((d - 0.55) / 0.45).max(0.0)
            };
            let k = (1.0 - out(x).hypot(out(y))).clamp(0.0, 1.0);
            data.extend([0, 0, 0, (k * k * 215.0) as u8]);
        }
    }
    Image::new(
        Extent3d {
            width: N as u32,
            height: N as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    )
}

/// How much bigger than the box [`contact_shadow`] is laid.
pub const CONTACT_SHADOW_SCALE: f32 = 1.0 / 0.58;

/// Lays the tiles onto a box model at their real size, from the side each triangle
/// faces, with U (the grain) running level. (The models' own UVs stretch a tile around the
/// whole box.) Also adds the tangents normal maps need. Does nothing the second time.
pub fn project_uvs(mesh: &mut Mesh) {
    if mesh.contains_attribute(Mesh::ATTRIBUTE_TANGENT) {
        return;
    }
    // Every triangle its own corners: neighbours may be seen from different sides.
    mesh.duplicate_vertices();
    let (
        Some(VertexAttributeValues::Float32x3(positions)),
        Some(VertexAttributeValues::Float32x3(normals)),
    ) = (
        mesh.attribute(Mesh::ATTRIBUTE_POSITION),
        mesh.attribute(Mesh::ATTRIBUTE_NORMAL),
    )
    else {
        return;
    };
    let mut uvs = Vec::with_capacity(positions.len());
    let mut tangents = Vec::with_capacity(positions.len());
    for (p, n) in positions.chunks_exact(3).zip(normals.chunks_exact(3)) {
        let p = [0, 1, 2].map(|i| Vec3::from(p[i]));
        let face = (p[1] - p[0]).cross(p[2] - p[0]).abs();
        // Directions of U and V in space.
        let (du, dv) = if face.y >= face.x && face.y >= face.z {
            (Vec3::X, Vec3::Z)
        } else if face.z >= face.x {
            (Vec3::X, Vec3::NEG_Y)
        } else {
            (Vec3::Z, Vec3::NEG_Y)
        };
        for i in 0..3 {
            uvs.push([p[i].dot(du) / TILE, p[i].dot(dv) / TILE]);
            let n = Vec3::from(n[i]);
            let t = (du - n * du.dot(n)).normalize_or(du);
            let w = if n.cross(t).dot(dv) < 0.0 { -1.0 } else { 1.0 };
            tangents.push([t.x, t.y, t.z, w]);
        }
    }
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_TANGENT, tangents);
}
