//! The 3D memory box on the tabletop (one at a time, see [`Room::on_table`]): keeps its
//! entity in sync with its data, moving it about, hover/select via Bevy picking, the lid swinging open
//! (with a warm glow inside) when a box is opened, and floating name tags.

use std::collections::HashMap;
use std::f32::consts::{PI, TAU};

use bevy::input::mouse::AccumulatedMouseScroll;
use bevy::picking::events::{PointerClick, PointerOut, PointerOver, PointerPress};
use bevy::picking::pointer::PointerButton;
use bevy::prelude::*;
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, egui};
use storykeep_shared::{Appearance, BoxDims, BoxPlacement, BoxRole, BoxStyle, MemoryBox, limits};
use uuid::Uuid;

use crate::api::Api;
use crate::lang::{t, tf};
use crate::textures::{CONTACT_SHADOW_SCALE, contact_shadow};
use crate::camera::{
    CameraControl, CameraInput, FocusCamera, OrbitCamera, PAN_LIMIT, wheel_lines,
};
use crate::contents::{self, ItemFocus, LidDown, ShutLid};
use crate::editor::{PendingSaves, beside_box, box_card_placement};
use crate::model::{BoxModel, BoxModels, spawn_model};
use crate::panels::{PanelKind, PanelPlacement};
use crate::state::{AppState, OpenBox, Room, Selection};
use crate::typing;
use crate::ui::{UiPointer, UiSet, palette};

pub struct BoxesPlugin;

impl Plugin for BoxesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<BoxEntities>()
            .init_resource::<Renaming>()
            .init_resource::<BoxLayout>()
            .init_resource::<BoxDrag>()
            .init_resource::<KnobHover>()
            .add_systems(
                Update,
                drag_box
                    // Holding a box must win over panning the camera.
                    .before(CameraInput)
                    .before(layout_boxes)
                    .run_if(in_state(AppState::Room)),
            )
            .add_systems(
                OnExit(AppState::Room),
                |mut d: ResMut<BoxDrag>, mut c: ResMut<CameraControl>| {
                    d.0 = None;
                    c.grabbed = false;
                },
            )
            .add_systems(
                Update,
                (
                    layout_boxes,
                    sync_boxes,
                    frame_table_on_load,
                    focus_selected_box,
                    pulse_on_open,
                    animate_boxes,
                )
                    .chain(),
            )
            .add_systems(OnExit(AppState::Room), despawn_all_boxes)
            .add_systems(
                EguiPrimaryContextPass,
                name_plate
                    .in_set(UiSet::Overlay)
                    .run_if(in_state(AppState::Room)),
            );
    }
}

// ---------------------------------------------------------------------------------------
// Materials
// ---------------------------------------------------------------------------------------

fn srgba(c: storykeep_shared::Rgba) -> Color {
    Color::srgba(c.r, c.g, c.b, c.a)
}

fn base_emissive(a: &Appearance) -> LinearRgba {
    let e = srgba(a.emissive).to_linear();
    LinearRgba::rgb(e.red, e.green, e.blue) * a.emissive_strength
}

pub fn apply_appearance(m: &mut StandardMaterial, a: &Appearance) {
    m.base_color = srgba(a.base_color).with_alpha(1.0);
    m.alpha_mode = AlphaMode::Opaque;
    m.metallic = a.metallic;
    m.perceptual_roughness = a.roughness;
    m.reflectance = a.reflectance;
    m.clearcoat = a.clearcoat;
    m.clearcoat_perceptual_roughness = 0.1;
    m.emissive = base_emissive(a);
}

pub fn material_from_appearance(a: &Appearance) -> StandardMaterial {
    let mut m = StandardMaterial::default();
    apply_appearance(&mut m, a);
    m
}

// ---------------------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------------------

/// Where each box stands on the tabletop: where I put it ([`MemoryBox::placement`]),
/// else the middle.
#[derive(Resource, Default)]
pub struct BoxLayout(HashMap<Uuid, BoxPlacement>);

impl BoxLayout {
    pub fn position(&self, id: Uuid) -> Option<Vec3> {
        self.0.get(&id).map(|p| Vec3::new(p.x, 0.0, p.z))
    }

    pub fn spot(&self, id: Uuid) -> Option<BoxPlacement> {
        self.0.get(&id).copied()
    }
}

/// A box stands where I put it, else in the middle.
fn layout_boxes(room: Res<Room>, mut layout: ResMut<BoxLayout>) {
    if !room.is_changed() {
        return;
    }
    layout.0 = room
        .boxes
        .iter()
        .map(|b| {
            let middle = BoxPlacement {
                x: 0.0,
                z: 0.0,
                rotation: 0.0,
            };
            (b.id, b.placement.unwrap_or(middle))
        })
        .collect();
}

fn spot_transform(p: BoxPlacement) -> Transform {
    Transform::from_xyz(p.x, 0.0, p.z).with_rotation(Quat::from_rotation_y(p.rotation))
}

/// Keeps an angle in −π..π (well inside what the server accepts).
pub fn wrap_angle(a: f32) -> f32 {
    (a + PI).rem_euclid(TAU) - PI
}

// ---------------------------------------------------------------------------------------
// Moving boxes around the table
// ---------------------------------------------------------------------------------------

/// A box pressed with the pointer: dragging moves it (and the wheel turns it meanwhile).
#[derive(Resource, Default)]
struct BoxDrag(Option<Dragging>);

struct Dragging {
    id: Uuid,
    /// Screen position of the press.
    press: Vec2,
    /// Box position minus the point grabbed (x, z).
    offset: Vec2,
    /// How high above the table it was grabbed: that point stays under the pointer.
    height: f32,
    moved: bool,
    /// Turning it by its knob instead of moving it.
    turn: Option<Turn>,
}

/// Turning a box by its knob: the knob follows the pointer around the box's middle.
#[derive(Clone, Copy)]
struct Turn {
    /// The box's middle on the table (x, z).
    center: Vec2,
    /// Angle of the pointer around it when grabbed, and the box's turn then.
    from: f32,
    start: f32,
}

/// The brass knob at a box's corner: drag it around to turn the box.
#[derive(Component)]
struct TurnKnob {
    box_id: Uuid,
}

/// The box whose knob is under the pointer.
#[derive(Resource, Default)]
struct KnobHover(Option<Uuid>);

/// Angle of a table x/z vector, matching `Quat::from_rotation_y`.
fn angle_of(v: Vec2) -> f32 {
    (-v.y).atan2(v.x)
}

fn on_knob_over(mut ev: On<PointerOver>, knobs: Query<&TurnKnob>, mut hover: ResMut<KnobHover>) {
    ev.propagate(false);
    if let Ok(k) = knobs.get(ev.entity) {
        hover.0 = Some(k.box_id);
    }
}

fn on_knob_out(mut ev: On<PointerOut>, knobs: Query<&TurnKnob>, mut hover: ResMut<KnobHover>) {
    ev.propagate(false);
    if let Ok(k) = knobs.get(ev.entity)
        && hover.0 == Some(k.box_id)
    {
        hover.0 = None;
    }
}

fn on_knob_press(
    mut ev: On<PointerPress>,
    knobs: Query<&TurnKnob>,
    ui: Res<UiPointer>,
    layout: Res<BoxLayout>,
    camera: Single<(&Camera, &GlobalTransform), With<OrbitCamera>>,
    mut drag: ResMut<BoxDrag>,
    mut control: ResMut<CameraControl>,
) {
    ev.propagate(false);
    if ev.button != PointerButton::Primary || ui.over_ui || control.grabbed {
        return;
    }
    let Ok(knob) = knobs.get(ev.entity) else {
        return;
    };
    let (camera, gt) = *camera;
    let (Some(spot), Some(hit)) = (
        layout.spot(knob.box_id),
        table_point(ev.pointer.position, camera, gt, 0.0),
    ) else {
        return;
    };
    let center = Vec2::new(spot.x, spot.z);
    drag.0 = Some(Dragging {
        id: knob.box_id,
        press: ev.pointer.position,
        offset: Vec2::ZERO,
        height: 0.0,
        moved: false,
        turn: Some(Turn {
            center,
            from: angle_of(hit - center),
            start: spot.rotation,
        }),
    });
    control.grabbed = true;
}

fn on_knob_click(mut ev: On<PointerClick>) {
    // Not a click on the table (which would close the open box).
    ev.propagate(false);
}

/// The point under a screen position, `height` above the tabletop (x, z).
fn table_point(
    screen: Vec2,
    camera: &Camera,
    gt: &GlobalTransform,
    height: f32,
) -> Option<Vec2> {
    let ray = camera.viewport_to_world(gt, screen).ok()?;
    let dist = ray.intersect_plane(Vec3::Y * height, InfinitePlane3d::new(Vec3::Y))?;
    let p = ray.get_point(dist);
    Some(Vec2::new(p.x, p.z))
}

/// Pressing a box picks it up, unless it is the open box with an item in hand (then the
/// press is about that item).
fn on_press(
    mut ev: On<PointerPress>,
    bodies: Query<&BoxBody>,
    ui: Res<UiPointer>,
    selection: Res<Selection>,
    focus: Res<ItemFocus>,
    layout: Res<BoxLayout>,
    camera: Single<(&Camera, &GlobalTransform), With<OrbitCamera>>,
    mut drag: ResMut<BoxDrag>,
    mut control: ResMut<CameraControl>,
) {
    ev.propagate(false);
    if ev.button != PointerButton::Primary || ui.over_ui || control.grabbed {
        return;
    }
    let Some(id) = body_id(&bodies, ev.entity) else {
        return;
    };
    if selection.selected == Some(id) && focus.selected.is_some() {
        return;
    }
    let (camera, gt) = *camera;
    let height = ev.hit.position.map_or(0.0, |p| p.y.max(0.0));
    let (Some(at), Some(hit)) = (
        layout.position(id),
        table_point(ev.pointer.position, camera, gt, height),
    ) else {
        return;
    };
    drag.0 = Some(Dragging {
        id,
        press: ev.pointer.position,
        offset: Vec2::new(at.x, at.z) - hit,
        height,
        moved: false,
        turn: None,
    });
    control.grabbed = true;
}

/// How high a box is picked up to be moved.
const LIFT: f32 = 0.045;
/// How far it leans back from the way it is moved (radians, and per m/s).
const MAX_LEAN: f32 = 0.09;
const LEAN: f32 = 0.05;
/// How quickly it follows the hand: a heavy box comes along a little late (per second).
const FOLLOW: f32 = 9.0;
/// Let go it falls (m/s²) and hardly bounces.
const GRAVITY: f32 = 8.5;
const BOUNCE: f32 = 0.1;

/// The way a box hangs in the hand and comes down on the table.
#[derive(Default)]
struct Swing {
    /// Bottom above the table, and how fast that changes.
    lift: f32,
    fall: f32,
    /// Where it stood last frame, and its eased speed over the table (x, z).
    was: Option<Vec2>,
    speed: Vec2,
}

impl Swing {
    fn step(&mut self, held: bool, at: Vec2, dt: f32) {
        let dt = dt.clamp(1e-3, 0.05);
        let moved = self.was.map_or(Vec2::ZERO, |was| at - was) / dt;
        self.was = Some(at);
        // Put back in line or loaded elsewhere, it isn't being swung.
        let speed = if held { moved } else { Vec2::ZERO };
        self.speed += (speed - self.speed) * (1.0 - (-dt * 9.0).exp());
        if held {
            self.lift = approach(self.lift, LIFT, dt, 8.0);
            self.fall = 0.0;
        } else if self.lift > 0.0 || self.fall != 0.0 {
            self.fall -= GRAVITY * dt;
            self.lift += self.fall * dt;
            if self.lift <= 0.0 {
                self.lift = 0.0;
                self.fall = if self.fall < -0.12 {
                    -self.fall * BOUNCE
                } else {
                    0.0
                };
            }
        }
    }

    /// Its bottom trails behind the hand holding it. In the box's own frame, itself
    /// turned by `rotation`.
    fn lean(&self, rotation: f32) -> Quat {
        let v = (self.speed * LEAN).clamp_length_max(MAX_LEAN) * (self.lift / LIFT).min(1.0);
        let v = Quat::from_rotation_y(-rotation) * Vec3::new(v.x, 0.0, v.y);
        Quat::from_scaled_axis(Vec3::new(-v.z, 0.0, v.x))
    }
}

/// Follows the pointer with the box picked up; saves where it was put down.
fn drag_box(
    buttons: Res<ButtonInput<MouseButton>>,
    touches: Res<bevy::input::touch::Touches>,
    window: Single<&Window, With<bevy::window::PrimaryWindow>>,
    scroll: Res<AccumulatedMouseScroll>,
    camera: Single<(&Camera, &GlobalTransform), With<OrbitCamera>>,
    layout: Res<BoxLayout>,
    time: Res<Time>,
    api: Res<Api>,
    mut drag: ResMut<BoxDrag>,
    mut room: ResMut<Room>,
    mut control: ResMut<CameraControl>,
) {
    let Some(d) = drag.0.as_mut() else {
        return;
    };
    let held = contents::pointer(&buttons, &touches, &window, false)
        .filter(|_| !contents::pinching(&touches));
    let Some(screen) = held else {
        // Let go (or a second finger came down: a pinch that began on the box).
        control.grabbed = false;
        if d.moved
            && let Some(placement) = room.get(d.id).map(|b| b.placement)
        {
            *room.placing.entry(d.id).or_default() += 1;
            api.place_box(d.id, placement.as_ref());
        }
        drag.0 = None;
        return;
    };
    let Some(mut spot) = layout.spot(d.id) else {
        control.grabbed = false;
        drag.0 = None;
        return;
    };
    // A knob turns as soon as it is pulled; a box moves once it is clearly dragged.
    let threshold = if d.turn.is_some() {
        2.0
    } else if touches.iter().next().is_some() {
        crate::panels::TOUCH_SLOP
    } else {
        6.0
    };
    if !d.moved && screen.distance(d.press) > threshold {
        d.moved = true;
        control.moved = true;
    }
    let (camera, gt) = *camera;
    if let Some(turn) = d.turn {
        if d.moved
            && let Some(hit) = table_point(screen, camera, gt, 0.0)
            && hit.distance(turn.center) > 0.02
        {
            spot.rotation = wrap_angle(turn.start + angle_of(hit - turn.center) - turn.from);
        }
    } else if d.moved
        && let Some(hit) = table_point(screen, camera, gt, d.height + LIFT)
    {
        let at = (hit + d.offset).clamp_length_max(PAN_LIMIT);
        let dt = time.delta_secs();
        spot.x = approach(spot.x, at.x, dt, FOLLOW);
        spot.z = approach(spot.z, at.y, dt, FOLLOW);
    }
    let lines = wheel_lines(&scroll, &window);
    if lines != 0.0 {
        // A notch turns it by 15°.
        spot.rotation = wrap_angle(spot.rotation + lines.clamp(-3.0, 3.0) * PI / 12.0);
        d.moved = true;
        control.moved = true;
    }
    if let Some(b) = room.get(d.id)
        && b.placement != Some(spot)
        && d.moved
        && let Some(b) = room.get_mut(d.id)
    {
        b.placement = Some(spot);
    }
}

// ---------------------------------------------------------------------------------------
// Entities
// ---------------------------------------------------------------------------------------

/// Root of a box: where it stands on the table.
#[derive(Component)]
pub struct BoxRoot;

/// Animated frame of a box (child of [`BoxRoot`]): lifts and pops. Its descendants are
/// the pickable model meshes, whose pointer events bubble up to here.
#[derive(Component)]
pub struct BoxBody {
    pub id: Uuid,
    /// Style of the current model.
    style: BoxStyle,
    /// The [`BoxModel`] entity.
    model: Entity,
    /// Warm light inside the box, brightening as the lid opens.
    glow: Entity,
    /// The brass knob at the front right corner that turns the box ([`TurnKnob`]).
    knob: Entity,
    /// Seconds since the pointer was last on or near the box (the knob shows meanwhile).
    away: f32,
    hover: f32,
    select: f32,
    pulse: f32,
    /// 0 → 1 when the box first appears.
    appear: f32,
    /// Lid openness, 0 (closed) ..= 1 (open).
    pub lid: f32,
    swing: Swing,
    /// The soft dark under it, on the table.
    contact: Entity,
    /// The wax seal over the lock of a time capsule still shut.
    wax: Entity,
}

#[derive(Component)]
struct ContactShadow;

#[derive(Component)]
struct WaxSeal;

/// A disc of red wax over the lock with two ends of ribbon hanging from it.
fn spawn_wax(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    body: Entity,
    b: &MemoryBox,
) -> Entity {
    let d = dims_of(b);
    let mut material = |r: f32, g: f32, b: f32, roughness: f32| {
        materials.add(StandardMaterial {
            base_color: Color::srgb(r, g, b),
            perceptual_roughness: roughness,
            ..default()
        })
    };
    let wax = material(0.5, 0.05, 0.04, 0.32);
    let ribbon = material(0.42, 0.07, 0.06, 0.8);
    let front = Quat::from_rotation_x(PI / 2.0);
    commands
        .spawn((
            WaxSeal,
            Transform::from_xyz(0.0, d.height - 0.07, d.depth * 0.5 + 0.062),
            Visibility::Hidden,
            ChildOf(body),
        ))
        .with_children(|c| {
            for (radius, z) in [(0.082, 0.0), (0.056, 0.007)] {
                c.spawn((
                    Mesh3d(meshes.add(Cylinder::new(radius, 0.02).mesh().resolution(28))),
                    MeshMaterial3d(wax.clone()),
                    Transform::from_xyz(0.0, 0.0, z).with_rotation(front),
                    Pickable::IGNORE,
                ));
            }
            for side in [-1.0, 1.0] {
                c.spawn((
                    Mesh3d(meshes.add(Cuboid::new(0.04, 0.17, 0.004))),
                    MeshMaterial3d(ribbon.clone()),
                    Transform::from_xyz(side * 0.034, -0.11, -0.012)
                        .with_rotation(Quat::from_rotation_z(side * 0.24)),
                    Pickable::IGNORE,
                ));
            }
        })
        .id()
}

struct BoxEntity {
    root: Entity,
    body: Entity,
    material: Handle<StandardMaterial>,
}

#[derive(Resource, Default)]
pub struct BoxEntities(HashMap<Uuid, BoxEntity>);

impl BoxEntities {
    pub fn root(&self, id: Uuid) -> Option<Entity> {
        self.0.get(&id).map(|e| e.root)
    }

    pub fn body(&self, id: Uuid) -> Option<Entity> {
        self.0.get(&id).map(|e| e.body)
    }
}

pub fn dims_of(b: &MemoryBox) -> BoxDims {
    b.style.dims()
}

/// Light from inside an open box (the art's glowing interior).
fn glow_light() -> PointLight {
    PointLight {
        color: Color::srgb(1.0, 0.88, 0.7),
        intensity: 0.0,
        range: 2.5,
        radius: 0.2,
        shadow_maps_enabled: false,
        ..default()
    }
}

/// Radius of a box's turn knob.
const KNOB_RADIUS: f32 = 0.045;

/// The brass turn knob of box `id`, standing on the table at its corner (placed by
/// [`animate_boxes`]); hidden until the pointer comes near the box.
fn spawn_knob(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    root: Entity,
    id: Uuid,
) -> Entity {
    let brass = materials.add(StandardMaterial {
        base_color: Color::srgb(0.74, 0.57, 0.31),
        metallic: 0.7,
        perceptual_roughness: 0.38,
        emissive: LinearRgba::rgb(0.05, 0.035, 0.012),
        ..default()
    });
    commands
        .spawn((
            TurnKnob { box_id: id },
            Mesh3d(meshes.add(Cylinder::new(KNOB_RADIUS, 0.024).mesh().resolution(24))),
            MeshMaterial3d(brass.clone()),
            Transform::default(),
            Visibility::Hidden,
            ChildOf(root),
        ))
        .with_children(|c| {
            // A grip across the top, so it reads as something to turn.
            c.spawn((
                Mesh3d(meshes.add(Cuboid::new(KNOB_RADIUS * 1.7, 0.016, 0.014))),
                MeshMaterial3d(brass),
                Transform::from_xyz(0.0, 0.018, 0.0),
            ));
        })
        .observe(on_knob_over)
        .observe(on_knob_out)
        .observe(on_knob_press)
        .observe(on_knob_click)
        .id()
}

fn sync_boxes(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    room: Res<Room>,
    layout: Res<BoxLayout>,
    models: Res<BoxModels>,
    mut entities: ResMut<BoxEntities>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut roots: Query<&mut Transform, With<BoxRoot>>,
    mut bodies: Query<&mut BoxBody>,
    state: Res<State<AppState>>,
    mut images: ResMut<Assets<Image>>,
    mut contact: Local<Option<Handle<StandardMaterial>>>,
) {
    if !room.is_changed() || *state.get() != AppState::Room {
        return;
    }
    // Despawn boxes that left the table.
    entities.0.retain(|id, e| {
        let keep = room.is_on_table(*id);
        if !keep {
            commands.entity(e.root).despawn();
        }
        keep
    });

    if let Some(b) = room.on_table() {
        let at = layout.spot(b.id).map(spot_transform).unwrap_or_default();
        if let Some(e) = entities.0.get(&b.id) {
            if let Ok(mut t) = roots.get_mut(e.root)
                && *t != at
            {
                *t = at;
            }
            if let Ok(mut body) = bodies.get_mut(e.body)
                && body.style != b.style
            {
                // Swap in the model of the new style.
                commands.entity(body.model).despawn();
                body.style = b.style;
                body.pulse = 0.6;
                body.model = spawn_model(
                    &mut commands,
                    &models,
                    e.body,
                    b.style,
                    e.material.clone(),
                    true,
                );
            }
            if let Some(mut m) = materials.get_mut(&e.material) {
                apply_appearance(&mut m, &b.appearance);
            }
            return;
        }

        let material = materials.add(material_from_appearance(&b.appearance));
        let id = b.id;
        let root = commands
            .spawn((
                BoxRoot,
                at,
                Visibility::default(),
                DespawnOnExit(AppState::Room),
            ))
            .id();
        let body = commands
            .spawn((
                Transform::from_scale(Vec3::splat(0.01)),
                Visibility::default(),
                ChildOf(root),
            ))
            .observe(on_over)
            .observe(on_out)
            .observe(on_press)
            .observe(on_click)
            .id();
        let model = spawn_model(
            &mut commands,
            &models,
            body,
            b.style,
            material.clone(),
            true,
        );
        // The soft dark where it stands on the cloth.
        let foot = b.style.dims();
        let foot = Vec2::new(foot.width, foot.depth) * CONTACT_SHADOW_SCALE;
        let contact_entity = commands.spawn((
            Mesh3d(meshes.add(Plane3d::new(Vec3::Y, foot * 0.5))),
            MeshMaterial3d(
                contact
                    .get_or_insert_with(|| {
                        materials.add(StandardMaterial {
                            base_color_texture: Some(images.add(contact_shadow())),
                            unlit: true,
                            alpha_mode: AlphaMode::Blend,
                            ..default()
                        })
                    })
                    .clone(),
            ),
            Transform::from_xyz(0.0, 0.004, 0.0),
            // Stays on the table when the box is lifted.
            ChildOf(root),
            ContactShadow,
            Pickable::IGNORE,
            bevy::light::NotShadowCaster,
        ))
        .id();
        let wax = spawn_wax(&mut commands, &mut meshes, &mut materials, body, b);
        let glow = commands
            .spawn((glow_light(), Transform::default(), ChildOf(body)))
            .id();
        let knob = spawn_knob(&mut commands, &mut meshes, &mut materials, root, id);
        commands.entity(body).insert(BoxBody {
            id,
            style: b.style,
            model,
            glow,
            knob,
            away: 10.0,
            hover: 0.0,
            select: 0.0,
            pulse: 0.0,
            appear: 0.0,
            lid: 0.0,
            swing: Swing {
                // Comes down onto the table.
                lift: 0.35,
                ..default()
            },
            contact: contact_entity,
            wax,
        });
        entities.0.insert(
            id,
            BoxEntity {
                root,
                body,
                material,
            },
        );
    }
}

fn despawn_all_boxes(mut entities: ResMut<BoxEntities>) {
    // Entities are despawned by `DespawnOnExit`.
    entities.0.clear();
}

/// Frames the opened box and its card. Closing it leaves the camera where it is, so
/// you keep looking at the box as its lid comes down (and at what lies on top).
fn focus_selected_box(
    selection: Res<Selection>,
    room: Res<Room>,
    layout: Res<BoxLayout>,
    camera: Single<&Camera, With<OrbitCamera>>,
    mut last: Local<Option<Uuid>>,
    mut focus: MessageWriter<FocusCamera>,
) {
    if !selection.is_changed() || *last == selection.selected {
        return;
    }
    *last = selection.selected;
    if let Some((b, at)) = selection
        .selected
        .and_then(|id| Some((room.get(id)?, layout.position(id)?)))
    {
        focus.write(if crate::panels::is_narrow(&camera) {
            // The box in the upper half, its card below it.
            FocusCamera {
                target: Vec3::new(at.x, 0.0, at.z + 0.95),
                distance: 4.4,
            }
        } else {
            box_view(b, at)
        });
    }
}

/// Looks at the box on the table when another one is put there, unless it is open.
fn frame_table_on_load(
    room: Res<Room>,
    layout: Res<BoxLayout>,
    selection: Res<Selection>,
    camera: Single<&Camera, With<OrbitCamera>>,
    mut last: Local<Option<Uuid>>,
    mut focus: MessageWriter<FocusCamera>,
) {
    let now = room.on_table().map(|b| b.id);
    if *last != now {
        *last = now;
        if selection.selected.is_none() {
            let mut view = table_view(&room, &layout);
            if crate::panels::is_narrow(&camera) {
                view.distance *= 1.5;
            }
            focus.write(view);
        }
    }
}

/// Camera framing box `b` (standing at `at`) together with its floating card on the
/// right and room on the left for the card of an item picked up inside.
pub fn box_view(b: &MemoryBox, at: Vec3) -> FocusCamera {
    let d = dims_of(b);
    let card = box_card_placement(b, at);
    let card_w = PanelPlacement::world_width(PanelKind::Box, card.scale);
    let item = beside_box(b, at, PanelKind::Item, -1.0);
    let left = item.position.x - PanelPlacement::world_width(PanelKind::Item, item.scale) * 0.5;
    let right = card.position.x + card_w * 0.5;
    let width = right - left;
    FocusCamera {
        target: Vec3::new((left + right) * 0.5, 0.42, at.z + d.depth * 0.1),
        distance: (width * 0.95 + 0.55).max(1.9),
    }
}

/// Camera taking in the box on the table.
pub fn table_view(room: &Room, layout: &BoxLayout) -> FocusCamera {
    let mut min = Vec2::splat(f32::MAX);
    let mut max = Vec2::splat(f32::MIN);
    if let Some(b) = room.on_table()
        && let Some(at) = layout.position(b.id)
    {
        let d = dims_of(b);
        min = min.min(Vec2::new(at.x - d.width * 0.5, at.z - d.depth * 0.5));
        max = max.max(Vec2::new(at.x + d.width * 0.5, at.z + d.depth * 0.5));
    }
    if min.x > max.x {
        return FocusCamera {
            target: Vec3::new(0.0, 0.2, 0.0),
            distance: 3.5,
        };
    }
    let center = (min + max) * 0.5;
    let size = (max - min).max(Vec2::splat(1.0));
    FocusCamera {
        target: Vec3::new(center.x, 0.2, center.y),
        distance: (size.x + size.y * 0.8 + 0.8).clamp(2.4, 16.0),
    }
}

// ---------------------------------------------------------------------------------------
// Picking
// ---------------------------------------------------------------------------------------

fn body_id(bodies: &Query<&BoxBody>, entity: Entity) -> Option<Uuid> {
    bodies.get(entity).ok().map(|b| b.id)
}

fn on_over(
    ev: On<PointerOver>,
    bodies: Query<&BoxBody>,
    ui: Res<UiPointer>,
    mut selection: ResMut<Selection>,
) {
    if ui.over_ui {
        return;
    }
    if let Some(id) = body_id(&bodies, ev.entity) {
        selection.hovered = Some(id);
    }
}

fn on_out(ev: On<PointerOut>, bodies: Query<&BoxBody>, mut selection: ResMut<Selection>) {
    if let Some(id) = body_id(&bodies, ev.entity)
        && selection.hovered == Some(id)
    {
        selection.hovered = None;
    }
}

/// Clicking a box opens it. Clicking the open box itself puts down the item in hand, or
/// with nothing in hand shuts its lid (it stays selected, see `ShutLid`) or opens it again.
fn on_click(
    mut ev: On<PointerClick>,
    bodies: Query<&BoxBody>,
    ui: Res<UiPointer>,
    control: Res<CameraControl>,
    mut selection: ResMut<Selection>,
    mut focus: ResMut<ItemFocus>,
    mut shut: ResMut<ShutLid>,
) {
    ev.propagate(false);
    if ev.button != PointerButton::Primary || ui.over_ui || control.moved {
        return;
    }
    let Some(id) = body_id(&bodies, ev.entity) else {
        return;
    };
    if selection.selected == Some(id) {
        if focus.selected.is_some() {
            focus.selected = None;
        } else if shut.0 == Some(id) {
            shut.0 = None;
        } else {
            shut.0 = Some(id);
        }
    } else {
        selection.selected = Some(id);
    }
}

/// Clicking the empty table closes the open box.
pub fn deselect_on_table_click(
    ev: On<PointerClick>,
    ui: Res<UiPointer>,
    control: Res<CameraControl>,
    mut selection: ResMut<Selection>,
) {
    if ev.button == PointerButton::Primary
        && !ui.over_ui
        && !control.moved
        && selection.selected.is_some()
    {
        selection.selected = None;
    }
}

// ---------------------------------------------------------------------------------------
// Animation & feedback
// ---------------------------------------------------------------------------------------

/// A springy pop once, when a box's contents arrive. (`OpenBox` also changes on every
/// item edit and every frame an item is dragged: those must not make the box jump.)
fn pulse_on_open(
    open: Res<OpenBox>,
    mut popped: Local<Option<Uuid>>,
    mut bodies: Query<&mut BoxBody>,
) {
    if !open.is_changed() {
        return;
    }
    let loaded = open
        .detail
        .as_ref()
        .map(|d| d.memory_box.id)
        .filter(|id| open.id == Some(*id));
    if loaded == *popped {
        return;
    }
    *popped = loaded;
    let Some(id) = loaded else { return };
    for mut body in &mut bodies {
        if body.id == id {
            body.pulse = 1.0;
        }
    }
}

pub fn approach(current: f32, target: f32, dt: f32, speed: f32) -> f32 {
    current + (target - current) * (1.0 - (-dt * speed).exp())
}

fn animate_boxes(
    time: Res<Time>,
    room: Res<Room>,
    selection: Res<Selection>,
    open: Res<OpenBox>,
    entities: Res<BoxEntities>,
    mut bodies: Query<(&mut BoxBody, &mut Transform), Without<BoxRoot>>,
    mut models: Query<&mut BoxModel>,
    mut glows: Query<(&mut PointLight, &mut Transform), (Without<BoxBody>, Without<BoxRoot>)>,
    mut knobs: Query<
        (&mut Transform, &mut Visibility),
        (
            With<TurnKnob>,
            Without<BoxBody>,
            Without<BoxRoot>,
            Without<PointLight>,
        ),
    >,
    mut contacts: Query<
        (&mut Transform, &MeshMaterial3d<StandardMaterial>),
        (
            With<ContactShadow>,
            Without<TurnKnob>,
            Without<BoxBody>,
            Without<BoxRoot>,
            Without<PointLight>,
        ),
    >,
    mut waxes: Query<&mut Visibility, (With<WaxSeal>, Without<TurnKnob>)>,
    layout: Res<BoxLayout>,
    knob_hover: Res<KnobHover>,
    drag: Res<BoxDrag>,
    lid_down: Res<LidDown>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let dt = time.delta_secs();
    let t = time.elapsed_secs();
    if let Some(b) = room.on_table() {
        let Some(e) = entities.0.get(&b.id) else {
            return;
        };
        let Ok((mut body, mut transform)) = bodies.get_mut(e.body) else {
            return;
        };
        let hovered = selection.hovered == Some(b.id);
        let selected = selection.selected == Some(b.id);
        // The open box doesn't swell under the pointer: its contents would move with it.
        let swell = hovered && !selected;
        let hover = approach(body.hover, if swell { 1.0 } else { 0.0 }, dt, 12.0);
        let select = approach(body.select, if selected { 1.0 } else { 0.0 }, dt, 6.0);
        let pulse = (body.pulse - dt * 1.6).max(0.0);
        let appear = approach(body.appear, 1.0, dt, 6.0);
        // Open once the contents have arrived (unless the item in hand is on top of the
        // lid: then it is shut so that side faces you); peek while loading or hovered.
        let lid_target = if lid_down.0 == Some(b.id) || b.is_sealed() {
            0.0
        } else if selected && open.detail_for(b.id).is_some() {
            1.0
        } else if selected {
            0.12 + 0.05 * (t * 9.0).sin().abs()
        } else if hovered {
            0.08
        } else {
            0.0
        };
        let lid = approach(
            body.lid,
            lid_target,
            dt,
            if lid_target > body.lid { 4.0 } else { 7.0 },
        );
        if body.hover != hover
            || body.select != select
            || body.pulse != pulse
            || body.appear != appear
            || body.lid != lid
        {
            body.hover = hover;
            body.select = select;
            body.pulse = pulse;
            body.appear = appear;
            body.lid = lid;
        }

        // Springy pop: a damped wobble while `pulse` decays from 1 to 0.
        let pop = pulse * (pulse * 14.0).sin() * 0.12;
        let grow = (1.0 + hover * 0.03 + pop) * appear.max(0.01);
        let spot = layout.spot(b.id);
        let held = drag
            .0
            .as_ref()
            .is_some_and(|d| d.id == b.id && d.moved && d.turn.is_none());
        let at = spot.map_or(Vec2::ZERO, |p| Vec2::new(p.x, p.z));
        body.swing.step(held, at, dt);
        let lift = body.swing.lift;
        let target = Transform::from_xyz(0.0, lift, 0.0)
            .with_rotation(body.swing.lean(spot.map_or(0.0, |p| p.rotation)))
            .with_scale(Vec3::splat(grow));
        if let Ok(mut visible) = waxes.get_mut(body.wax) {
            let wanted = if b.is_sealed() {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            };
            if *visible != wanted {
                *visible = wanted;
            }
        }
        // Higher up its shadow on the table is wider and fainter.
        if let Ok((mut tf, material)) = contacts.get_mut(body.contact) {
            let up = (lift / 0.3).min(1.0);
            let scale = Vec3::splat((1.0 + up * 0.5) * appear.max(0.01));
            if tf.scale != scale {
                tf.scale = scale;
            }
            let color = Color::WHITE.with_alpha(1.0 - up * 0.85);
            if materials.get(&material.0).is_some_and(|m| m.base_color != color)
                && let Some(mut m) = materials.get_mut(&material.0)
            {
                m.base_color = color;
            }
        }
        if *transform != target {
            *transform = target;
        }

        if let Ok(mut model) = models.get_mut(body.model)
            && model.lid != lid
        {
            model.lid = lid;
        }

        // The turn knob shows while the pointer is on or near the box (lingering a
        // moment so it can be reached), and always while the box is open or turning.
        let near = hovered
            || selected
            || knob_hover.0 == Some(b.id)
            || drag.0.as_ref().is_some_and(|d| d.id == b.id);
        let away = if near { 0.0 } else { body.away + dt };
        if body.away != away {
            body.away = away;
        }
        let d = dims_of(b);
        if let Ok((mut knob_tf, mut knob_vis)) = knobs.get_mut(body.knob) {
            let shown = away < 1.2;
            let vis = if shown {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            };
            if *knob_vis != vis {
                *knob_vis = vis;
            }
            let big = if knob_hover.0 == Some(b.id) {
                1.25
            } else {
                1.0
            };
            let at = Transform::from_xyz(
                d.width * 0.5 + KNOB_RADIUS + 0.05,
                0.012,
                d.depth * 0.5 + KNOB_RADIUS + 0.05,
            )
            .with_scale(Vec3::splat(big * appear.max(0.01)));
            if *knob_tf != at {
                *knob_tf = at;
            }
        }

        if let Ok((mut light, mut light_tf)) = glows.get_mut(body.glow) {
            let intensity = 5_000.0 * lid * lid * d.width.max(d.depth);
            if light.intensity != intensity {
                light.intensity = intensity;
            }
            let at = Transform::from_xyz(0.0, d.height * 1.3, -d.depth * 0.15);
            if *light_tf != at {
                *light_tf = at;
            }
        }

        let glow = base_emissive(&b.appearance)
            + LinearRgba::rgb(0.6, 0.4, 0.2) * (hover * 0.12 + select * 0.04);
        let needs = materials
            .get(&e.material)
            .is_some_and(|m| m.emissive != glow);
        if needs && let Some(mut m) = materials.get_mut(&e.material) {
            m.emissive = glow;
        }
    }
}

/// The name plate in front of the box. Clicking it renames the box, there and then.
fn name_plate(
    mut contexts: EguiContexts,
    mut room: ResMut<Room>,
    selection: Res<Selection>,
    entities: Res<BoxEntities>,
    camera: Single<(&Camera, &GlobalTransform), With<OrbitCamera>>,
    roots: Query<&GlobalTransform, With<BoxRoot>>,
    presence: Res<crate::presence::Presence>,
    session: Res<crate::state::Session>,
    mut renaming: ResMut<Renaming>,
    mut saves: ResMut<PendingSaves>,
    time: Res<Time>,
) -> Result {
    let ctx = contexts.ctx_mut()?;
    let (camera, cam_gt) = *camera;
    // While the box is open its card has the stage.
    if selection.selected.is_some() {
        return Ok(());
    }
    let Some(b) = room.on_table() else {
        return Ok(());
    };
    let Some(root) = entities.0.get(&b.id).and_then(|e| roots.get(e.root).ok()) else {
        return Ok(());
    };
    let d = dims_of(b);
    // It hangs just below the box as you see it, from whatever side you look and however
    // it is turned: under the lowest of its corners on screen.
    let (hw, hd, top) = (d.width * 0.5, d.depth * 0.5, d.height + d.lid_height);
    let mut corners = Vec::with_capacity(8);
    for (x, y, z) in [-1.0, 1.0]
        .into_iter()
        .flat_map(|x| [0.0, top].map(move |y| (x, y)))
        .flat_map(|(x, y)| [-1.0, 1.0].map(move |z| (x, y, z)))
    {
        let world = root.transform_point(Vec3::new(x * hw, y, z * hd));
        if let Ok(p) = camera.world_to_viewport(cam_gt, world) {
            corners.push(p);
        }
    }
    if corners.len() < 8 {
        return Ok(());
    }
    let (left, right, bottom) = corners
        .iter()
        .fold((f32::MAX, f32::MIN, f32::MIN), |(l, r, b), p| {
            (l.min(p.x), r.max(p.x), b.max(p.y))
        });
    let mut more = Vec::new();
    if b.role != BoxRole::Owner {
        more.push(tf("from {}", &[&b.owner.display_name]));
    }
    if let Some(seal) = b.seal.filter(|s| s.is_shut()) {
        more.push(crate::capsule::tag(&seal));
    }
    more.extend(presence.line(b.id, &session));
    let (id, name, may_rename) = (b.id, b.name.clone(), b.role.can_edit());

    let mut new_name = None;
    egui::Area::new(egui::Id::new("name-plate"))
        .fixed_pos(egui::pos2((left + right) * 0.5, bottom + 6.0))
        .pivot(egui::Align2::CENTER_TOP)
        .constrain(false)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            crate::ui::leather(4).show(ui, |ui| {
                ui.visuals_mut().override_text_color = Some(palette::CREAM);
                ui.horizontal(|ui| {
                    if renaming.is(id) {
                        ui.set_min_width(210.0);
                        new_name = renaming.field(ui, 18.0);
                    } else if may_rename {
                        if crate::ui::rename_title(ui, &name, 18.0, palette::CREAM, 260.0) {
                            renaming.start(id, &name);
                        }
                    } else {
                        ui.label(egui::RichText::new(&name).font(egui::FontId::new(
                            18.0,
                            crate::ui::heading_family(),
                        )));
                    }
                    for text in &more {
                        ui.label(
                            egui::RichText::new(format!("\u{00b7} {text}"))
                                .size(13.0)
                                .color(palette::PAPER_EDGE),
                        );
                    }
                });
            });
        });
    if let Some(new) = new_name
        && let Some(b) = room.get_mut(id)
    {
        rename(b, new, &mut saves, time.elapsed_secs_f64());
    }
    Ok(())
}

/// Gives the box another name (saved like the rest of its looks).
pub fn rename(b: &mut MemoryBox, name: String, saves: &mut PendingSaves, now: f64) {
    if name != b.name {
        let old = b.clone();
        b.name = name;
        saves.mark(&old, b, now);
    }
}

/// The box being renamed in place, and its name so far.
#[derive(Resource, Default)]
pub struct Renaming {
    id: Option<Uuid>,
    text: String,
    /// The field is new: it still has to take the keyboard.
    fresh: bool,
}

impl Renaming {
    pub fn is(&self, id: Uuid) -> bool {
        self.id == Some(id)
    }

    pub fn start(&mut self, id: Uuid, name: &str) {
        *self = Self {
            id: Some(id),
            text: name.to_owned(),
            fresh: true,
        };
    }

    /// The field to type it in. Returns the new name when done; Escape leaves the old one.
    pub fn field(&mut self, ui: &mut egui::Ui, size: f32) -> Option<String> {
        let label = t("Name of the box");
        let limit = limits::BOX_NAME_MAX;
        let (r, _) = typing::singleline(ui, &mut self.text, label, limit, |edit| {
            edit.font(egui::FontId::new(size, crate::ui::heading_family()))
                .text_color(palette::INK)
                .desired_width(200.0)
        });
        if self.fresh {
            self.fresh = false;
            r.request_focus();
            typing::open(&r);
            return None;
        }
        if !r.lost_focus() {
            return None;
        }
        self.id = None;
        let name = self.text.trim();
        let keep = ui.input(|i| i.key_pressed(egui::Key::Escape)) || name.is_empty();
        (!keep).then(|| name.to_owned())
    }
}
