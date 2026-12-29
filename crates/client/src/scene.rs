//! The setting: a dark, rose-embroidered tablecloth under a warm lamp that follows the
//! view, fading into a dim room. Behind the login card, an open keepsake tin with a few
//! old photos and papers inside.

use bevy::asset::RenderAssetUsages;
use bevy::pbr::{DistanceFog, FogFalloff};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use storykeep_shared::{Appearance, BoxDims, BoxStyle, Rgba};

use crate::boxes::{deselect_on_table_click, material_from_appearance};
use crate::camera::{CameraControl, FocusCamera, OrbitCamera};
use crate::model::{BoxModel, BoxModels, interior, spawn_model};
use crate::state::AppState;
use crate::textures::{cloth_normals, tile_image, wear_cloth};
use crate::web;

/// The dark of the room (the clear colour; the fog ends up the same, see [`fog_color`]).
pub const TABLE_COLOR: Color = Color::srgb(0.045, 0.026, 0.022);

/// The fog colour that ends up on screen as [`TABLE_COLOR`], so the far table melts into
/// the background instead of meeting it at a visible edge.
///
/// Fog is mixed in before the camera's tone mapping (Khronos PBR Neutral), which
/// pulls very dark colours down by `m - 6.25 m²` (`m`: their darkest channel, below
/// 0.08) and would turn the room's dark red into black; the clear colour isn't tone
/// mapped. Undoing that: the input's darkest channel `m` must satisfy
/// `m - (m - 6.25 m²) = t` for the target's darkest channel `t`, so `m = √(t / 6.25)`,
/// and every channel is raised by the same `m - t`.
pub fn fog_color() -> Color {
    let t = TABLE_COLOR.to_linear();
    let darkest = t.red.min(t.green).min(t.blue);
    let lift = (darkest / 6.25).sqrt() - darkest;
    Color::linear_rgb(t.red + lift, t.green + lift, t.blue + lift)
}

/// The demo tin behind the login card.
const DEMO_SCALE: f32 = 1.45;
/// Where the camera looks on the login screen.
pub const LOGIN_VIEW: FocusCamera = FocusCamera {
    target: Vec3::new(0.0, 0.36, 0.22),
    distance: 3.0,
};
/// Where the login card hangs (its top edge): over the open tin, like the art.
pub const LOGIN_CARD: Vec3 = Vec3::new(0.0, 1.12, -0.3);

pub struct ScenePlugin;

impl Plugin for ScenePlugin {
    fn build(&self, app: &mut App) {
        trim_shaders(app);
        app.insert_resource(ClearColor(TABLE_COLOR))
            .insert_resource(GlobalAmbientLight {
                color: Color::srgb(1.0, 0.82, 0.66),
                brightness: 105.0,
                ..default()
            })
            .add_systems(Startup, spawn_table)
            .add_systems(OnEnter(AppState::Login), spawn_demo_tin)
            .add_systems(Update, (follow_lamp, fade_far_table, animate_demo_tin, apply_cloth));
    }
}

/// Swaps Bevy's shadow shader for one without the kinds of shadow not used here, which
/// take the browser many seconds to compile (see the file). Its loading has only been
/// asked for at this point; the file is read once the app runs.
fn trim_shaders(app: &App) {
    use bevy::asset::io::embedded::EmbeddedAssetRegistry;
    app.world().resource::<EmbeddedAssetRegistry>().insert_asset(
        "shadows.wesl".into(),
        "bevy_pbr/render/shadows.wesl".as_ref(),
        &include_bytes!("shaders/shadows.wesl")[..],
    );
}

#[derive(Component)]
struct Lamp;

#[derive(Component)]
struct DemoTin {
    model: Entity,
}

/// The tablecloth texture: one seamless tile, also the loading screen's background
/// (`index.html`).
const TABLECLOTH: &str = "assets/textures/tablecloth.svg";
/// Pixels the tile is drawn at.
const CLOTH_PIXELS: u32 = 1024;
/// World units one tile covers.
const CLOTH_TILE: f32 = 1.6;
/// The tablecloth's colour until its texture has loaded, and the tint over it after
/// (a little warmer than drawn).
const CLOTH_LOADING: Color = Color::srgb(0.1, 0.04, 0.04);
const CLOTH_TINT: Color = Color::srgb(1.0, 0.95, 0.93);

/// The tablecloth's material, waiting for its texture.
#[derive(Resource)]
struct ClothLoading {
    material: Handle<StandardMaterial>,
    pixels: async_channel::Receiver<Result<Vec<u8>, String>>,
}

/// Puts the tablecloth texture on once the browser has drawn it.
fn apply_cloth(
    mut commands: Commands,
    loading: Option<Res<ClothLoading>>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let Some(loading) = loading else {
        return;
    };
    let Ok(result) = loading.pixels.try_recv() else {
        return;
    };
    commands.remove_resource::<ClothLoading>();
    match result {
        Ok(mut rgba) => {
            if let Some(mut m) = materials.get_mut(&loading.material) {
                let size = CLOTH_PIXELS as usize;
                wear_cloth(size, &mut rgba);
                m.normal_map_texture = Some(images.add(cloth_normals(size, &rgba)));
                m.base_color_texture = Some(images.add(tile_image(size, rgba, true)));
                m.base_color = CLOTH_TINT;
            }
        }
        Err(e) => warn!("tablecloth: {e}"),
    }
}

fn spawn_table(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    // The tablecloth: one big plane (its edge always far inside the fog) with the
    // pattern repeating every `CLOTH_TILE`.
    const SIZE: f32 = 240.0;
    let mut mesh = Plane3d::new(Vec3::Y, Vec2::splat(SIZE * 0.5))
        .mesh()
        .build();
    if let Some(bevy::mesh::VertexAttributeValues::Float32x2(uvs)) =
        mesh.attribute_mut(Mesh::ATTRIBUTE_UV_0)
    {
        for uv in uvs {
            uv[0] *= SIZE / CLOTH_TILE;
            uv[1] *= SIZE / CLOTH_TILE;
        }
    }
    // For the weave's normal map: U runs along +X and V along +Z.
    let corners = mesh.count_vertices();
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_TANGENT,
        vec![[1.0, 0.0, 0.0, -1.0]; corners],
    );
    let material = materials.add(StandardMaterial {
        base_color: CLOTH_LOADING,
        perceptual_roughness: 0.95,
        reflectance: 0.2,
        ..default()
    });
    let (send, pixels) = async_channel::bounded(1);
    wasm_bindgen_futures::spawn_local(async move {
        let _ = send
            .send(web::rasterize_image(TABLECLOTH, CLOTH_PIXELS).await)
            .await;
    });
    commands.insert_resource(ClothLoading {
        material: material.clone(),
        pixels,
    });
    commands
        .spawn((
            Mesh3d(meshes.add(mesh)),
            MeshMaterial3d(material),
            Transform::default(),
        ))
        .observe(deselect_on_table_click);

    // Under the table, never seen: a sheet like the notes and photos, so that the browser
    // compiles their shader while loading and not when the first box is opened.
    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(0.01, 0.01, 0.01))),
        MeshMaterial3d(materials.add(StandardMaterial::default())),
        Transform::from_xyz(0.0, -1.0, 0.0),
        bevy::camera::visibility::NoFrustumCulling,
        bevy::light::NotShadowCaster,
        Pickable::IGNORE,
    ));

    // A warm lamp hanging over whatever you look at.
    commands.spawn((
        Lamp,
        SpotLight {
            color: Color::srgb(1.0, 0.93, 0.84),
            intensity: 3_300_000.0,
            range: 30.0,
            radius: 0.4,
            outer_angle: 0.72,
            inner_angle: 0.12,
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(0.6, 5.0, 2.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
}

/// The table fades into the dark room just past what you look at, however far you zoom
/// out, so its end is never seen.
///
/// Fog is measured from the camera, and from the usual tilt the far edge of the screen
/// is only about 1.6× as far as the point looked at: the fog has to start right behind
/// that point to show at all.
fn fade_far_table(mut camera: Single<(&OrbitCamera, &mut DistanceFog)>) {
    let (orbit, fog) = &mut *camera;
    let d = orbit.shown_distance();
    let falloff = FogFalloff::Linear {
        start: d * 1.05 + 0.3,
        end: d * 1.8 + 1.0,
    };
    if !matches!(
        (&fog.falloff, &falloff),
        (FogFalloff::Linear { start: a, end: b }, FogFalloff::Linear { start: c, end: e })
            if a == c && b == e
    ) {
        fog.falloff = falloff;
    }
}

/// The lamp hangs over the table, to the left and in front. It stays put while something
/// is moved about under it or the view turns, so that light and shadows belong to the
/// table; only slowly does it come along to where you look.
fn follow_lamp(
    camera: Single<&OrbitCamera>,
    control: Res<CameraControl>,
    time: Res<Time>,
    mut over: Local<Option<Vec3>>,
    mut lamp: Single<&mut Transform, With<Lamp>>,
) {
    let wanted = Vec3::new(camera.target.x, 0.0, camera.target.z);
    let target = over.get_or_insert(wanted);
    // A little way off is still well lit.
    if !control.grabbed && target.distance(wanted) > 1.2 {
        *target = target.lerp(wanted, 1.0 - (-time.delta_secs() * 1.2).exp());
    }
    let target = *target;
    let offset = Vec3::new(-3.0, 4.9, 2.4);
    let pose = Transform::from_translation(target + offset).looking_at(target, Vec3::Y);
    if **lamp != pose {
        **lamp = pose;
    }
}

/// Linear radiance of the dim room around the table in direction `d`: a bright lamp
/// overhead, dark walls, the deep red cloth below.
fn room_radiance(d: Vec3, lamp: bool) -> Vec3 {
    let ceiling = Vec3::new(0.42, 0.39, 0.35);
    let walls = Vec3::new(0.17, 0.15, 0.13);
    let floor = Vec3::new(0.09, 0.025, 0.02);
    let mut c = if d.y >= 0.0 {
        walls.lerp(ceiling, d.y.powf(1.5))
    } else {
        walls.lerp(floor, (-d.y).powf(0.5))
    };
    if lamp {
        let to_lamp = Vec3::new(0.1, 1.0, 0.35).normalize();
        c += Vec3::new(1.0, 0.93, 0.84) * (10.0 * (d.dot(to_lamp) - 1.0)).exp() * 1.8;
        // A dim window behind the viewer, for brass and lacquer to catch.
        let to_window = Vec3::new(-0.55, 0.35, 1.0).normalize();
        c += Vec3::new(0.62, 0.66, 0.74) * (14.0 * (d.dot(to_window) - 1.0)).exp();
    }
    c
}

/// Image-based lighting for the camera, generated (no asset files): metal needs a room
/// to reflect, or every tin looks like flat grey.
pub fn environment_map(images: &mut Assets<Image>) -> bevy::light::EnvironmentMapLight {
    use bevy::render::render_resource::{TextureViewDescriptor, TextureViewDimension};

    /// Values are stored halved so the lamp highlight fits in 8 bits.
    const RANGE: f32 = 2.0;
    let mut cube = |size: u32, lamp: bool| {
        let mut data = Vec::with_capacity((size * size * 6 * 4) as usize);
        for face in 0..6 {
            for y in 0..size {
                for x in 0..size {
                    let u = 2.0 * (x as f32 + 0.5) / size as f32 - 1.0;
                    let v = 2.0 * (y as f32 + 0.5) / size as f32 - 1.0;
                    // Cube face order +X, −X, +Y, −Y, +Z, −Z.
                    let d = match face {
                        0 => Vec3::new(1.0, -v, -u),
                        1 => Vec3::new(-1.0, -v, u),
                        2 => Vec3::new(u, 1.0, v),
                        3 => Vec3::new(u, -1.0, -v),
                        4 => Vec3::new(u, -v, 1.0),
                        _ => Vec3::new(-u, -v, -1.0),
                    }
                    .normalize();
                    let c = room_radiance(d, lamp) / RANGE;
                    for ch in [c.x, c.y, c.z] {
                        data.push((ch.clamp(0.0, 1.0) * 255.0).round() as u8);
                    }
                    data.push(255);
                }
            }
        }
        let mut image = Image::new(
            Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 6,
            },
            TextureDimension::D2,
            data,
            TextureFormat::Rgba8Unorm,
            RenderAssetUsages::RENDER_WORLD,
        );
        image.texture_view_descriptor = Some(TextureViewDescriptor {
            dimension: Some(TextureViewDimension::Cube),
            ..default()
        });
        images.add(image)
    };
    bevy::light::EnvironmentMapLight {
        // The diffuse map skips the lamp: irradiance is soft.
        diffuse_map: cube(8, false),
        specular_map: cube(64, true),
        intensity: 1400.0 * RANGE,
        ..default()
    }
}

fn sepia_image(images: &mut Assets<Image>, seed: u32) -> Option<Handle<Image>> {
    let rgba = web::render_sepia_photo(seed).ok()?;
    Some(images.add(Image::new(
        Extent3d {
            width: 256,
            height: 256,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        rgba,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    )))
}

/// The open keepsake tin behind the login card, with a few papers and photos inside.
fn spawn_demo_tin(
    mut commands: Commands,
    models: Res<BoxModels>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
) {
    let appearance = Appearance {
        base_color: Rgba::rgb(0.74, 0.73, 0.71),
        metallic: 0.6,
        roughness: 0.48,
        ..default()
    };
    let root = commands
        .spawn((
            Transform::from_scale(Vec3::splat(DEMO_SCALE)),
            Visibility::default(),
            DespawnOnExit(AppState::Login),
        ))
        .id();
    let model = spawn_model(
        &mut commands,
        &models,
        root,
        BoxStyle::Classic,
        materials.add(material_from_appearance(&appearance)),
        false,
    );
    commands.entity(root).insert(DemoTin { model });

    let d = BoxStyle::Classic.dims();
    commands.spawn((
        PointLight {
            color: Color::srgb(1.0, 0.88, 0.7),
            intensity: 7_000.0,
            range: 3.0,
            radius: 0.3,
            shadow_maps_enabled: false,
            ..default()
        },
        Transform::from_xyz(0.0, d.height * 1.4, -d.depth * 0.2),
        ChildOf(root),
    ));

    // Keepsakes: a sheet of paper and three polaroids, scattered.
    let area = interior(BoxStyle::Classic);
    let floor = BoxDims::WALL + 0.003;
    let paper = materials.add(StandardMaterial {
        base_color: Color::srgb(0.96, 0.94, 0.9),
        perceptual_roughness: 0.9,
        ..default()
    });
    let sheet = Vec2::new(area.x * 0.42, area.y * 0.7);
    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(sheet.x, 0.003, sheet.y))),
        MeshMaterial3d(paper.clone()),
        Transform::from_xyz(-area.x * 0.22, floor, area.y * 0.08)
            .with_rotation(Quat::from_rotation_y(0.08)),
        ChildOf(root),
        Pickable::IGNORE,
    ));
    for (i, (x, z, turn)) in [(0.12, 0.12, -0.12), (0.3, -0.05, 0.1), (0.05, -0.22, 0.05)]
        .into_iter()
        .enumerate()
    {
        let side = area.x * 0.26;
        let photo = materials.add(StandardMaterial {
            base_color_texture: sepia_image(&mut images, i as u32 + 1),
            perceptual_roughness: 0.8,
            ..default()
        });
        let at = Transform::from_xyz(
            x * area.x * 1.4,
            floor + 0.004 * (i as f32 + 1.0),
            z * area.y * 1.4,
        )
        .with_rotation(Quat::from_rotation_y(turn));
        commands
            .spawn((at, Visibility::default(), ChildOf(root)))
            .with_children(|c| {
                c.spawn((
                    Mesh3d(meshes.add(Cuboid::new(side, 0.003, side * 1.18))),
                    MeshMaterial3d(paper.clone()),
                    Pickable::IGNORE,
                ));
                c.spawn((
                    Mesh3d(meshes.add(Plane3d::new(Vec3::Y, Vec2::splat(side * 0.42)))),
                    MeshMaterial3d(photo),
                    Transform::from_xyz(0.0, 0.0021, -side * 0.06),
                    Pickable::IGNORE,
                ));
            });
    }
}

/// The demo tin's lid stands open, breathing a little.
fn animate_demo_tin(time: Res<Time>, tins: Query<&DemoTin>, mut models: Query<&mut BoxModel>) {
    for tin in &tins {
        if let Ok(mut model) = models.get_mut(tin.model) {
            model.lid = 0.93 + 0.02 * (time.elapsed_secs() * 0.8).sin();
        }
    }
}
