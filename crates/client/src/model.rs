//! Memory box models: one glTF per [`BoxStyle`] in `assets/models/` (node layout
//! `Box > Base, Hinge > Lid`; materials `Body`, `Lining`, `Trim`).
//!
//! [`spawn_model`] instantiates a model under a parent entity. Once the glTF instance is
//! ready its `Body` material is swapped for the box's own material and the `Base`,
//! `Hinge` and `Lid` nodes are found; from then on [`pose_models`] applies the lid
//! opening written into [`BoxModel`] each frame.

use bevy::gltf::{GltfAssetLabel, GltfMaterialName};
use bevy::prelude::*;
use bevy::world_serialization::WorldInstanceReady;
use storykeep_shared::{BoxDims, BoxStyle};

/// Lid rotation when fully open.
pub const LID_OPEN_ANGLE: f32 = 1.85;

pub struct ModelPlugin;

impl Plugin for ModelPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, (preload_models, make_brushed_metal))
            .add_systems(
                PostUpdate,
                (pose_models, sync_linings).before(TransformSystems::Propagate),
            );
    }
}

/// Keeps every model loaded so new boxes appear without a fetch.
#[derive(Resource)]
pub struct BoxModels(Vec<(BoxStyle, Handle<WorldAsset>)>);

impl BoxModels {
    fn get(&self, style: BoxStyle) -> Handle<WorldAsset> {
        self.0
            .iter()
            .find(|(s, _)| *s == style)
            .map(|(_, h)| h.clone())
            .unwrap_or_default()
    }
}

fn preload_models(mut commands: Commands, assets: Res<AssetServer>) {
    let handles = BoxStyle::ALL
        .into_iter()
        .map(|style| {
            let path = format!("models/{}.glb", style.as_str());
            (
                style,
                assets.load(GltfAssetLabel::Scene(0).from_asset(path)),
            )
        })
        .collect();
    commands.insert_resource(BoxModels(handles));
}

/// A spawned model. Owners write `lid`; [`pose_models`] applies them.
#[derive(Component)]
pub struct BoxModel {
    pub style: BoxStyle,
    /// Lid openness, 0 (closed) ..= 1 (open).
    pub lid: f32,
    body: Handle<StandardMaterial>,
    /// The inside: a darker shade of `body`, kept in step by [`sync_linings`].
    lining: Option<Handle<StandardMaterial>>,
    pickable: bool,
    parts: Option<Parts>,
}

#[derive(Clone, Copy)]
struct Parts {
    base: Entity,
    hinge: Entity,
    lid: Entity,
}

/// Instantiates the model for `style` as a child of `parent`, with `body` as the box's
/// material. With `pickable == false` the meshes ignore the pointer; otherwise pointer
/// events bubble up to `parent`.
pub fn spawn_model(
    commands: &mut Commands,
    models: &BoxModels,
    parent: Entity,
    style: BoxStyle,
    body: Handle<StandardMaterial>,
    pickable: bool,
) -> Entity {
    commands
        .spawn((
            WorldAssetRoot(models.get(style)),
            BoxModel {
                style,
                lid: 0.0,
                body,
                lining: None,
                pickable,
                parts: None,
            },
            Transform::default(),
            ChildOf(parent),
        ))
        .observe(on_model_ready)
        .id()
}

fn on_model_ready(
    ev: On<WorldInstanceReady>,
    mut commands: Commands,
    mut models: Query<&mut BoxModel>,
    children: Query<&Children>,
    names: Query<&Name>,
    materials: Query<&GltfMaterialName>,
    mut assets: ResMut<Assets<StandardMaterial>>,
    brushed: Res<BrushedMetal>,
) {
    let Ok(mut model) = models.get_mut(ev.entity) else {
        return;
    };
    // Brushed metal on the outside, a darker shade of it inside.
    if let Some(mut body) = assets.get_mut(&model.body)
        && body.base_color_texture.is_none()
    {
        body.base_color_texture = Some(brushed.0.clone());
    }
    let lining = assets.get(&model.body).map(lining_of).unwrap_or_default();
    let lining = assets.add(lining);
    model.lining = Some(lining.clone());
    let mut parts = (None, None, None);
    for e in children.iter_descendants(ev.entity) {
        match names.get(e).map(|n| n.as_str()) {
            Ok("Base") => parts.0 = Some(e),
            Ok("Hinge") => parts.1 = Some(e),
            Ok("Lid") => parts.2 = Some(e),
            _ => {}
        }
        if let Ok(material) = materials.get(e) {
            let mut entity = commands.entity(e);
            match material.0.as_str() {
                "Body" => {
                    entity.insert(MeshMaterial3d(model.body.clone()));
                }
                "Lining" => {
                    entity.insert(MeshMaterial3d(lining.clone()));
                }
                _ => {}
            }
            if !model.pickable {
                entity.insert(Pickable::IGNORE);
            }
        }
    }
    match parts {
        (Some(base), Some(hinge), Some(lid)) => model.parts = Some(Parts { base, hinge, lid }),
        _ => error!(
            "box model {:?} is missing Base/Hinge/Lid nodes",
            model.style
        ),
    }
}

/// Rotation of the lid hinge for an openness in 0..=1.
pub fn lid_rotation(open: f32) -> Quat {
    Quat::from_rotation_x(-open.clamp(0.0, 1.0) * LID_OPEN_ANGLE)
}

fn pose_models(models: Query<&BoxModel>, mut transforms: Query<&mut Transform, Without<BoxModel>>) {
    for model in &models {
        let Some(parts) = model.parts else { continue };
        let d = model.style.dims();
        let poses = [
            (parts.base, Transform::IDENTITY),
            (
                parts.hinge,
                Transform::from_xyz(0.0, d.height, -d.depth * 0.5)
                    .with_rotation(lid_rotation(model.lid)),
            ),
            (parts.lid, Transform::IDENTITY),
        ];
        for (entity, pose) in poses {
            if let Ok(mut t) = transforms.get_mut(entity)
                && *t != pose
            {
                *t = pose;
            }
        }
    }
}

/// Rectangle on the box floor that items can be laid out in (centered on the origin),
/// clear of the rounded inner corners.
pub fn interior(style: BoxStyle) -> Vec2 {
    let d = style.dims();
    (Vec2::new(d.width, d.depth) - 2.0 * BoxDims::WALL) * 0.94
}

/// A darker, slightly rougher shade of a box's material for its inside.
fn lining_of(body: &StandardMaterial) -> StandardMaterial {
    let c = body.base_color.to_srgba();
    StandardMaterial {
        base_color: Color::srgba(c.red * 0.62, c.green * 0.6, c.blue * 0.58, c.alpha),
        perceptual_roughness: (body.perceptual_roughness + 0.12).min(1.0),
        // Plain inside: brushing would show as rings on the lid.
        base_color_texture: None,
        ..body.clone()
    }
}

/// Keeps each lining in step with its box's (live-edited) material.
fn sync_linings(models: Query<&BoxModel>, mut assets: ResMut<Assets<StandardMaterial>>) {
    for model in &models {
        let Some(lining) = &model.lining else {
            continue;
        };
        let Some(wanted) = assets.get(&model.body).map(lining_of) else {
            continue;
        };
        let stale = assets.get(lining).is_some_and(|m| {
            m.base_color != wanted.base_color
                || m.metallic != wanted.metallic
                || m.perceptual_roughness != wanted.perceptual_roughness
                || m.emissive != wanted.emissive
        });
        if stale && let Some(mut m) = assets.get_mut(lining) {
            *m = wanted;
        }
    }
}

/// Streaky grey texture that makes plain metal read as brushed.
#[derive(Resource)]
pub struct BrushedMetal(pub Handle<Image>);

fn make_brushed_metal(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    use bevy::asset::RenderAssetUsages;
    use bevy::image::{ImageAddressMode, ImageSampler, ImageSamplerDescriptor};
    use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

    const SIZE: u32 = 256;
    let hash = |i: u32| {
        let mut x = i.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
        x ^= x >> 15;
        x = x.wrapping_mul(0x2C1B_3C6D);
        x ^= x >> 12;
        (x % 1000) as f32 / 1000.0
    };
    let mut data = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        // Streaks run along U (around the box): brightness varies across rows.
        let row = 0.9 + 0.06 * hash(y) + 0.03 * hash(y / 7 + 9000);
        for x in 0..SIZE {
            let v = (row + 0.03 * (hash(y * SIZE + x) - 0.5)).clamp(0.0, 1.0);
            let b = (v * 255.0) as u8;
            data.extend([b, b, b, 255]);
        }
    }
    let mut image = Image::new(
        Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        ..ImageSamplerDescriptor::linear()
    });
    commands.insert_resource(BrushedMetal(images.add(image)));
}
