//! Floating paper cards: the UI lives in the 3D scene instead of in sidebars.
//!
//! Every [`PanelKind`] has its own egui context, drawn by an off-screen camera into a
//! texture that is shown on a quad in the world. Each frame:
//!
//! 1. the owning module decides where (if anywhere) its card floats by writing a
//!    [`PanelPlacement`] into [`Panels`];
//! 2. its egui pass ([`PanelPass`]) draws the card with [`card`], which records the card's
//!    rectangle;
//! 3. [`update_panels`] trims the quad to that rectangle (so the empty part of the
//!    texture neither shows nor catches clicks), turns it to face the camera and
//!    shows/hides it.
//!
//! The mouse reaches a card through `bevy_picking` (see [`on_panel_move`]). A finger comes
//! out of nowhere, with no move before it: [`aim_touches`] finds the card under it before
//! egui hears of the touch. Keyboard input goes to the card last clicked (bevy_egui's
//! focused non-window context); on phones see `typing.rs`.

use std::collections::HashMap;

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{ClearColorConfig, RenderTarget};
use bevy::ecs::schedule::ScheduleLabel;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::picking::events::PointerMove;
use bevy::picking::mesh_picking::ray_cast::{MeshRayCast, MeshRayCastSettings, RayCastVisibility};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureUsages};
use bevy::ecs::system::SystemParam;
use bevy::input::touch::{TouchInput, TouchPhase};
use bevy::picking::PickingSystems;
use bevy_egui::input::{EguiContextPointerPosition, HoveredNonWindowEguiContext};
use bevy_egui::picking::{PickableEguiContext, handle_out_system, handle_over_system};
use bevy_egui::{EguiContext, EguiInputSet, EguiSchedule, PrimaryEguiContext, egui};

use crate::camera::OrbitCamera;
use crate::ui::{UiPointer, UiToggles, palette};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PanelKind {
    /// The opened box: adding things, the selected item, customizing, sharing.
    Box,
    /// The item picked up in the open box (beside the box, opposite its card).
    Item,
    /// Friends (connections).
    People,
    /// The empty table: start the first box.
    Welcome,
}

impl PanelKind {
    const ALL: [PanelKind; 4] = [
        PanelKind::Box,
        PanelKind::Item,
        PanelKind::People,
        PanelKind::Welcome,
    ];

    /// Room for the card (and its shadow) in egui points.
    fn size(self) -> Vec2 {
        match self {
            // Only its Customize tab scrolls.
            PanelKind::Box => Vec2::new(440.0, 760.0),
            PanelKind::Item => Vec2::new(380.0, 720.0),
            // Room for the lists of people to grow to `people::LISTS_MAX_HEIGHT`.
            PanelKind::People => Vec2::new(360.0, 720.0),
            PanelKind::Welcome => Vec2::new(400.0, 320.0),
        }
    }

    /// Whether the card is drawn over the scene instead of in it: the friends card (pinned
    /// to the screen, so boxes you zoom in on would come in front of it).
    fn on_top(self) -> bool {
        self == PanelKind::People
    }

    /// The whole drawing surface: the card plus room below it for popups (the colour
    /// picker) to hang off the card instead of being cut off by its edge.
    fn surface(self) -> Vec2 {
        match self {
            PanelKind::Box => self.size() + Vec2::new(0.0, 380.0),
            // The "Put it" menu.
            PanelKind::Item => self.size() + Vec2::new(0.0, 240.0),
            _ => self.size(),
        }
    }
}

/// The egui pass of a panel: add the systems that draw it here.
#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
pub struct PanelPass(pub PanelKind);

/// The render layer of cards drawn over the scene ([`PanelKind::on_top`]), seen only by
/// the screen-UI camera (`camera::spawn_camera`).
pub const ON_TOP_LAYER: usize = 1;

/// Most texture pixels per egui point: what the textures have room for.
const ZOOM: f32 = 2.0;

/// How finely to draw a card that takes `screen` physical pixels per point on screen: as
/// finely as it is seen. Drawn finer and shrunk, thin strokes of letters would drop out.
fn density_for(screen: f32, now: f32) -> f32 {
    let wanted = ((screen * 8.0).round() / 8.0).clamp(0.75, ZOOM);
    // Not back and forth while something moves a little.
    if (screen - now).abs() < 0.1 { now } else { wanted }
}
/// egui points per world unit at `scale == 1`.
const POINTS_PER_UNIT: f32 = 330.0;
/// Room for the card's drop shadow around it, in points.
const SHADOW: f32 = 14.0;

/// Where a card floats this frame.
#[derive(Clone, Copy, Debug)]
pub struct PanelPlacement {
    /// World position of the middle of the card's top edge (cards grow downwards).
    pub position: Vec3,
    /// Size multiplier.
    pub scale: f32,
    /// Extra turn around the vertical axis (radians) on top of facing the camera.
    pub turn: f32,
}

impl PanelPlacement {
    pub fn at(position: Vec3) -> Self {
        Self {
            position,
            scale: 1.0,
            turn: 0.0,
        }
    }

    /// World width of a card of `kind` at this placement.
    pub fn world_width(kind: PanelKind, scale: f32) -> f32 {
        (card_width(kind) + 2.0 * SHADOW) / POINTS_PER_UNIT * scale
    }
}

/// What of a panel's surface was drawn last frame, in egui points.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Drawn {
    /// Everything to show: the card with its shadow, plus any popups hanging off it.
    rect: egui::Rect,
    /// The card alone (with its shadow).
    card: egui::Rect,
    /// Texture pixels per point it was drawn at.
    density: f32,
    /// Middle of the card's top edge (the quad hangs from here, popups or not).
    anchor: egui::Pos2,
}

/// Where each panel floats (`None`: hidden), what was drawn last frame, and how the
/// pointer over the cards should be shared with the camera.
#[derive(Resource, Default)]
pub struct Panels {
    placement: HashMap<PanelKind, PanelPlacement>,
    drawn: HashMap<PanelKind, Drawn>,
    /// Panels whose widgets have the pointer: it is over a button, field, slider, …
    /// or dragging one. Elsewhere on a card the pointer works the camera.
    captures: HashMap<PanelKind, bool>,
    /// Texture pixels per egui point each card is drawn at ([`density_for`]).
    density: HashMap<PanelKind, f32>,
    /// How much each card was enlarged by hand (1 = as it comes).
    zoom: HashMap<PanelKind, f32>,
}

/// How far a card can be zoomed out and in.
const ZOOM_RANGE: std::ops::RangeInclusive<f32> = 0.7..=2.4;

impl Panels {
    pub fn show(&mut self, kind: PanelKind, placement: PanelPlacement) {
        self.placement.insert(kind, placement);
    }

    /// The card of `kind` as last drawn (popups left out), in world units at
    /// `scale == 1` around the middle of its top edge (x right, y up).
    pub fn card_extent(&self, kind: PanelKind) -> Option<Rect> {
        let d = self.drawn.get(&kind)?;
        let zoom = self.zoom(kind);
        let x = |p: f32| (p - d.anchor.x) / POINTS_PER_UNIT * zoom;
        let y = |p: f32| (d.anchor.y - p) / POINTS_PER_UNIT * zoom;
        Some(Rect::new(
            x(d.card.left()),
            y(d.card.bottom()),
            x(d.card.right()),
            y(d.card.top()),
        ))
    }

    pub fn hide(&mut self, kind: PanelKind) {
        self.placement.remove(&kind);
    }

    pub fn is_shown(&self, kind: PanelKind) -> bool {
        self.placement.contains_key(&kind)
    }

    /// Whether the card of `kind` wants the pointer (see [`Panels::captures`]).
    pub fn captures_pointer(&self, kind: PanelKind) -> bool {
        self.captures.get(&kind).copied().unwrap_or(false)
    }

    fn density(&self, kind: PanelKind) -> f32 {
        self.density.get(&kind).copied().unwrap_or(ZOOM)
    }

    pub fn zoom(&self, kind: PanelKind) -> f32 {
        self.zoom.get(&kind).copied().unwrap_or(1.0)
    }

    /// Enlarges the card of `kind` (`factor` > 1) or shrinks it.
    pub fn zoom_by(&mut self, kind: PanelKind, factor: f32) {
        let zoom = (self.zoom(kind) * factor).clamp(*ZOOM_RANGE.start(), *ZOOM_RANGE.end());
        self.zoom.insert(kind, zoom);
    }
}

/// Marks a panel's egui context (its off-screen camera).
#[derive(Component)]
pub struct PanelContext(pub PanelKind);

/// The quad a panel is shown on.
#[derive(Component)]
struct PanelQuad {
    kind: PanelKind,
    context: Entity,
    /// What the mesh currently covers.
    shown: Option<Drawn>,
}

pub struct PanelsPlugin;

impl Plugin for PanelsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Panels>()
            .add_systems(Startup, spawn_panels)
            .add_systems(
                PreUpdate,
                aim_touches
                    .in_set(EguiInputSet::InitReading)
                    .before(PickingSystems::Backend),
            )
            .add_systems(
                PostUpdate,
                update_panels.before(TransformSystems::Propagate),
            );
        for kind in PanelKind::ALL {
            app.init_schedule(PanelPass(kind));
        }
    }
}

fn spawn_panels(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for (i, kind) in PanelKind::ALL.into_iter().enumerate() {
        let px = (kind.surface() * ZOOM).as_uvec2();
        let size = Extent3d {
            width: px.x,
            height: px.y,
            depth_or_array_layers: 1,
        };
        // Only ever on the graphics card: no copy of all those zeros here.
        let mut image = Image {
            data: None,
            ..default()
        };
        image.texture_descriptor.usage |= TextureUsages::RENDER_ATTACHMENT;
        image.texture_descriptor.size = size;
        let image = images.add(image);

        let context = commands
            .spawn((
                Camera2d,
                Camera {
                    order: -10 - i as isize,
                    is_active: false,
                    clear_color: ClearColorConfig::Custom(Color::NONE),
                    ..default()
                },
                RenderTarget::Image(image.clone().into()),
                RenderLayers::none(),
                EguiSchedule::new(PanelPass(kind)),
                PanelContext(kind),
            ))
            .id();

        let unit = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
        let mesh = meshes.add(quad(unit, egui::pos2(0.5, 0.0), Vec2::ONE));
        let mut panel_quad = commands.spawn((
                PanelQuad {
                    kind,
                    context,
                    shown: None,
                },
                Mesh3d(mesh),
                MeshMaterial3d(materials.add(StandardMaterial {
                    base_color_texture: Some(image),
                    alpha_mode: AlphaMode::Premultiplied,
                    unlit: true,
                    // Paper stays paper-coloured, even far down the table.
                    fog_enabled: false,
                    ..default()
                })),
                Transform::default(),
                Visibility::Hidden,
                bevy::light::NotShadowCaster,
                PickableEguiContext(context),
            ));
        if kind.on_top() {
            panel_quad.insert(RenderLayers::layer(ON_TOP_LAYER));
        }
        panel_quad
            .observe(handle_over_system)
            .observe(handle_out_system)
            .observe(on_panel_move);
    }
}

/// A quad facing +Z showing `rect` of a `surface`-sized texture (both in egui points),
/// placed so that the point `anchor` of the surface is at the origin.
fn quad(rect: egui::Rect, anchor: egui::Pos2, surface: Vec2) -> Mesh {
    let at = |p: egui::Pos2| {
        [
            (p.x - anchor.x) / POINTS_PER_UNIT,
            (anchor.y - p.y) / POINTS_PER_UNIT,
            0.0,
        ]
    };
    let uv = |p: egui::Pos2| [p.x / surface.x, p.y / surface.y];
    let corners = [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
    ];
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, corners.map(at).to_vec())
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 0.0, 1.0]; 4])
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, corners.map(uv).to_vec())
    .with_inserted_indices(Indices::U32(vec![0, 2, 1, 0, 3, 2]))
}

fn update_panels(
    mut panels: ResMut<Panels>,
    camera: Single<(&Transform, &Camera), (With<OrbitCamera>, Without<PanelQuad>)>,
    mut quads: Query<(&mut PanelQuad, &mut Mesh3d, &mut Transform, &mut Visibility)>,
    mut cameras: Query<&mut Camera, (With<PanelContext>, Without<OrbitCamera>)>,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    let (camera, view) = *camera;
    for (mut q, mut mesh3d, mut transform, mut visibility) in &mut quads {
        let placement = panels.placement.get(&q.kind).copied();
        let drawn = panels.drawn.get(&q.kind).copied();
        // Render the texture while shown; show the quad once a card has been drawn.
        if let Ok(mut cam) = cameras.get_mut(q.context)
            && cam.is_active != placement.is_some()
        {
            cam.is_active = placement.is_some();
        }
        let (Some(placement), Some(drawn)) = (placement, drawn) else {
            if *visibility != Visibility::Hidden {
                *visibility = Visibility::Hidden;
            }
            continue;
        };
        if *visibility != Visibility::Inherited {
            *visibility = Visibility::Inherited;
        }
        if q.shown != Some(drawn) {
            // A new mesh (not an edit in place) so picking bounds are recomputed too.
            mesh3d.0 = meshes.add(quad(
                drawn.rect,
                drawn.anchor,
                q.kind.surface() * ZOOM / drawn.density,
            ));
            q.shown = Some(drawn);
        }
        let mut target = Transform {
            translation: placement.position,
            rotation: camera.rotation * Quat::from_rotation_y(placement.turn),
            scale: Vec3::splat(placement.scale * panels.zoom(q.kind)),
        };
        let narrow = is_narrow(view);
        if narrow && let Some(k) = fit_narrow(&mut target, &drawn, q.kind, camera, view) {
            target.scale *= k * panels.zoom(q.kind);
        }
        if narrow || panels.zoom(q.kind) != 1.0 {
            let fitted = keep_in_view(&mut target, &drawn, camera, view);
            // (Not below its own size: then it is the screen that is small.)
            if fitted < 1.0 && panels.zoom(q.kind) > 1.0 {
                panels.zoom_by(q.kind, fitted);
            }
        }
        // Cards are in the scene now: keep them standing above the tabletop, however
        // low the view is tilted. Not the friends card: it is pinned in front of the
        // camera and drawn over the scene (the table can't hide it), and lifting it
        // would push it up the screen when zoomed in close to the table.
        let r = drawn.rect;
        let lowest = [r.left_bottom(), r.right_bottom()]
            .map(|p| {
                let local = Vec3::new(
                    (p.x - drawn.anchor.x) / POINTS_PER_UNIT,
                    (drawn.anchor.y - p.y) / POINTS_PER_UNIT,
                    0.0,
                );
                target.transform_point(local).y
            })
            .into_iter()
            .fold(f32::MAX, f32::min);
        const CLEARANCE: f32 = 0.03;
        if q.kind != PanelKind::People && lowest < CLEARANCE {
            target.translation.y += CLEARANCE - lowest;
        }
        if *transform != target {
            *transform = target;
        }
        // Physical pixels a point of the card takes up on screen, at its middle.
        let gt = GlobalTransform::from(*camera);
        let at = |x: f32| {
            let p = target.transform_point(Vec3::new(x / POINTS_PER_UNIT, 0.0, 0.0));
            view.world_to_viewport(&gt, p).ok()
        };
        if let (Some(a), Some(b)) = (at(-50.0), at(50.0)) {
            let ratio = view.target_scaling_factor().unwrap_or(1.0);
            let seen = a.distance(b) / 100.0 * ratio;
            let now = panels.density(q.kind);
            let wanted = density_for(seen, now);
            if wanted != now {
                panels.density.insert(q.kind, wanted);
            }
        }
    }
}

/// Upright phones: no room beside the box, so the cards go below it.
pub fn is_narrow(camera: &Camera) -> bool {
    camera
        .logical_viewport_size()
        .is_some_and(|s| s.x < 640.0 && s.y > s.x)
}

/// Puts a card on the lower part of a narrow screen, facing it. Returns the scale that
/// makes it as wide as the screen, or as tall as that part.
fn fit_narrow(
    card: &mut Transform,
    drawn: &Drawn,
    kind: PanelKind,
    eye: &Transform,
    camera: &Camera,
) -> Option<f32> {
    /// Distance in front of the eye: nearer than the box.
    const DEPTH: f32 = 0.9;
    let size = camera.logical_viewport_size()?;
    let gt = GlobalTransform::from(*eye);
    let middle = eye.translation + *eye.forward() * DEPTH;
    let here = camera.world_to_viewport(&gt, middle).ok()?;
    let per_unit = camera
        .world_to_viewport(&gt, middle + *eye.right())
        .ok()?
        .x
        - here.x;
    let units = |points: f32| points / POINTS_PER_UNIT * per_unit;
    let (w, h) = (units(drawn.card.width()), units(drawn.card.height()));
    let room = if kind == PanelKind::People { 0.75 } else { 0.54 };
    let k = ((size.x - 12.0) / w).min(size.y * room / h);
    // Its top edge hangs from the middle of where it goes.
    let top = size.y - 6.0 - h * k;
    card.translation = middle + *eye.up() * ((here.y - top) / per_unit);
    card.rotation = eye.rotation;
    card.scale = Vec3::ONE;
    Some(k)
}

/// Moves an enlarged card so that all of it is on screen (shrunk to fit if it must be:
/// returns by how much), then towards the eye until it is clear of the box and the table. That doesn't change
/// how it looks.
fn keep_in_view(
    card: &mut Transform,
    drawn: &Drawn,
    eye: &Transform,
    camera: &Camera,
) -> f32 {
    const MARGIN: f32 = 8.0;
    let mut fitted = 1.0;
    let r = drawn.card;
    let corners = [r.left_top(), r.right_top(), r.left_bottom(), r.right_bottom()].map(|p| {
        Vec3::new(
            (p.x - drawn.anchor.x) / POINTS_PER_UNIT,
            (drawn.anchor.y - p.y) / POINTS_PER_UNIT,
            0.0,
        )
    });
    let gt = GlobalTransform::from(*eye);
    let Some(size) = camera.logical_viewport_size() else {
        return fitted;
    };
    // Its perspective changes a little as it moves: a few times is close enough.
    for _ in 0..4 {
        let mut on = Rect::EMPTY;
        for c in corners {
            let Ok(p) = camera.world_to_viewport(&gt, card.transform_point(c)) else {
                return fitted;
            };
            on = on.union_point(p);
        }
        let fit = ((size - 2.0 * MARGIN) / on.size()).min_element();
        if fit < 0.999 {
            card.scale *= fit;
            fitted *= fit;
            continue;
        }
        let shift = |min: f32, max: f32, size: f32| {
            let past_end = (max - (size - MARGIN)).max(0.0);
            (min - MARGIN - past_end).min(0.0).abs() - past_end
        };
        let by = Vec2::new(
            shift(on.min.x, on.max.x, size.x),
            shift(on.min.y, on.max.y, size.y),
        );
        let (Ok(a), Ok(b)) = (
            camera.world_to_viewport(&gt, card.translation),
            camera.world_to_viewport(&gt, card.translation + *eye.right()),
        ) else {
            return fitted;
        };
        let per_unit = (b.x - a.x).abs().max(1.0);
        card.translation += (*eye.right() * by.x - *eye.up() * by.y) / per_unit;
    }
    let lowest = corners
        .map(|c| card.transform_point(c).y)
        .into_iter()
        .fold(f32::MAX, f32::min);
    const CLEARANCE: f32 = 0.04;
    let high = eye.translation.y;
    // In front of the box, too, which it may well cover now.
    let mut k = 0.6_f32;
    if lowest < CLEARANCE && high > CLEARANCE + 0.05 {
        k = k.min((high - CLEARANCE) / (high - lowest));
    }
    card.translation = eye.translation + (card.translation - eye.translation) * k;
    card.scale *= k;
    fitted
}

/// Like bevy_egui's world-space pointer handler, but in egui points (the panels render
/// at [`ZOOM`]× for crisp text).
fn on_panel_move(
    event: On<PointerMove>,
    mut ray_cast: MeshRayCast,
    cameras: Query<(&Camera, &GlobalTransform), Without<PanelContext>>,
    quads: Query<&PickableEguiContext>,
    mut pointers: Query<&mut EguiContextPointerPosition>,
    panel_quads: Query<&PanelQuad>,
    panels: Res<Panels>,
) {
    let Ok((camera, camera_tf)) = cameras.get(event.hit.camera) else {
        return;
    };
    let Ok(ray) = camera.viewport_to_world(camera_tf, event.pointer.position) else {
        return;
    };
    let settings = MeshRayCastSettings {
        visibility: RayCastVisibility::Visible,
        filter: &|e| quads.contains(e),
        early_exit_test: &|_| true,
    };
    let Some((entity, hit)) = ray_cast.cast_ray(ray, &settings).first() else {
        return;
    };
    let (Ok(&PickableEguiContext(context)), Ok(q), Some(uv)) =
        (quads.get(*entity), panel_quads.get(*entity), hit.uv)
    else {
        return;
    };
    let surface = q.kind.surface() * ZOOM / panels.density(q.kind);
    if let Ok(mut pointer) = pointers.get_mut(context) {
        pointer.position = egui::pos2(uv.x * surface.x, uv.y * surface.y);
    }
}

/// A finger that moved less than this (logical pixels) didn't move: it is a tap.
pub const TOUCH_SLOP: f32 = 10.0;

/// Tells egui which card a finger comes down on, and where, before it hears of the touch;
/// and the scene whether something on the screen is in between.
fn aim_touches(
    mut touches: MessageReader<TouchInput>,
    camera: Single<(&Camera, &GlobalTransform), With<OrbitCamera>>,
    mut ray_cast: MeshRayCast,
    quads: Query<(&PanelQuad, &Visibility)>,
    mut contexts: Query<(&mut EguiContext, Has<PrimaryEguiContext>)>,
    mut pointers: Query<&mut EguiContextPointerPosition>,
    mut panels: ResMut<Panels>,
    toggles: Res<UiToggles>,
    mut ui: ResMut<UiPointer>,
    // The finger on a card, and the card.
    mut held: Local<Option<(u64, Entity)>>,
    mut commands: Commands,
) {
    let (camera, camera_tf) = *camera;
    for touch in touches.read() {
        let first = touch.phase == TouchPhase::Started && held.is_none();
        let on_screen = first
            && contexts
                .iter_mut()
                .any(|(mut ctx, primary)| {
                    let ctx = ctx.get_mut();
                    // Fingers are less exact than a mouse.
                    ctx.options_mut(|o| {
                        o.input_options.max_click_dist = TOUCH_SLOP * 1.5;
                        o.input_options.max_click_duration = 1.2;
                    });
                    ctx.all_styles_mut(|s| s.interaction.interact_radius = TOUCH_SLOP);
                    primary && crate::ui::covers(ctx, touch.position)
                });
        if first {
            *held = None;
            commands.remove_resource::<HoveredNonWindowEguiContext>();
            ui.panel = None;
            ui.over_ui = on_screen || toggles.menu_open();
        }
        if on_screen {
            continue;
        }
        let mine = held.filter(|(id, _)| *id == touch.id).map(|(_, c)| c);
        if (first || mine.is_some())
            && let Ok(ray) = camera.viewport_to_world(camera_tf, touch.position)
        {
            let settings = MeshRayCastSettings {
                visibility: RayCastVisibility::Any,
                filter: &|e| quads.get(e).is_ok_and(|(_, v)| *v != Visibility::Hidden),
                early_exit_test: &|_| false,
            };
            let hits = ray_cast.cast_ray(ray, &settings);
            let hit = hits
                .iter()
                .filter_map(|(e, hit)| Some((quads.get(*e).ok()?.0, hit.uv?)))
                // A finger that came down on a card stays with that one.
                .filter(|(q, _)| mine.is_none_or(|m| m == q.context))
                // The nearest, but for one drawn over the scene.
                .min_by_key(|(q, _)| !q.kind.on_top());
            if let Some((q, uv)) = hit {
                let surface = q.kind.surface() * ZOOM / panels.density(q.kind);
                if let Ok(mut pointer) = pointers.get_mut(q.context) {
                    pointer.position = egui::pos2(uv.x * surface.x, uv.y * surface.y);
                }
                if first {
                    *held = Some((touch.id, q.context));
                    commands.insert_resource(HoveredNonWindowEguiContext(q.context));
                    ui.panel = Some(q.kind);
                    // What is under the finger there is known once the card was drawn.
                    panels.captures.insert(q.kind, false);
                }
            }
        }
        if matches!(touch.phase, TouchPhase::Ended | TouchPhase::Canceled) && mine.is_some() {
            *held = None;
        }
    }
}

/// Where on the screen a point of a card is.
#[derive(SystemParam)]
pub struct PanelPoints<'w, 's> {
    panels: Res<'w, Panels>,
    quads: Query<'w, 's, (&'static PanelQuad, &'static GlobalTransform)>,
    camera: Single<'w, 's, (&'static Camera, &'static GlobalTransform), With<OrbitCamera>>,
}

impl PanelPoints<'_, '_> {
    /// In logical pixels. `None` while the card isn't shown.
    pub fn on_screen(&self, kind: PanelKind, p: egui::Pos2) -> Option<Vec2> {
        if !self.panels.is_shown(kind) {
            return None;
        }
        let anchor = self.panels.drawn.get(&kind)?.anchor;
        let (_, quad) = self.quads.iter().find(|(q, _)| q.kind == kind)?;
        let local = Vec3::new(
            (p.x - anchor.x) / POINTS_PER_UNIT,
            (anchor.y - p.y) / POINTS_PER_UNIT,
            0.0,
        );
        let (camera, eye) = *self.camera;
        camera.world_to_viewport(eye, quad.transform_point(local)).ok()
    }
}

/// The card drawn in `ctx`, if it is one's.
pub fn kind_of(ctx: &egui::Context) -> Option<PanelKind> {
    ctx.data(|d| d.get_temp(egui::Id::new("panel-kind")))
}

/// Inner width of a panel's card, in points.
fn card_width(kind: PanelKind) -> f32 {
    kind.size().x - 2.0 * SHADOW
}

/// Draws a panel's paper card and remembers its rectangle (including the shadow).
pub fn card(
    ctx: &egui::Context,
    panels: &mut Panels,
    kind: PanelKind,
    add: impl FnOnce(&mut egui::Ui),
) {
    let density = panels.density(kind);
    if ctx.zoom_factor() != density {
        ctx.set_zoom_factor(density);
    }
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("panel-kind"), kind));
    let width = card_width(kind);
    let area_id = egui::Id::new(("card", kind as u8));
    let rect = egui::Area::new(area_id)
        .fixed_pos(egui::pos2(SHADOW, SHADOW))
        // The paper itself takes no clicks: pressing it and dragging moves the camera.
        .sense(egui::Sense::hover())
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(palette::PAPER)
                .stroke(egui::Stroke::new(1.0, palette::PAPER_EDGE))
                .corner_radius(10)
                .inner_margin(egui::Margin::symmetric(22, 18))
                .shadow(egui::Shadow {
                    offset: [0, 4],
                    blur: (SHADOW as u8).saturating_sub(2),
                    spread: 0,
                    color: egui::Color32::from_black_alpha(110),
                })
                .show(ui, |ui| {
                    let inner = width - 44.0;
                    ui.set_width(inner);
                    // Cards never scroll as a whole: they grow to fit, and only a long
                    // part of one scrolls, in a [`scroll_area`].
                    add(ui);
                });
        })
        .response
        .rect;
    let card = rect.expand(SHADOW);
    // Popups (the colour picker, tooltips) are areas of their own: show them too, even
    // where they hang off the card.
    let popups = ctx.memory(|m| {
        m.areas()
            .visible_layer_ids()
            .into_iter()
            .filter(|l| l.id != area_id && l.order != egui::Order::Background)
            .filter_map(|l| m.area_rect(l.id))
            .fold(egui::Rect::NOTHING, |all, r| all.union(r.expand(4.0)))
    });
    // Drawn less finely there is more room than needed.
    let surface = kind.surface() * ZOOM / ctx.pixels_per_point();
    let surface = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(surface.x, surface.y));
    panels.drawn.insert(
        kind,
        Drawn {
            rect: card.union(popups).intersect(surface),
            card,
            anchor: egui::pos2(card.center().x, card.top()),
            density: ctx.pixels_per_point(),
        },
    );
    panels.captures.insert(kind, pointer_on_widget(ctx));
    // A [`scroll_area`] under the pointer keeps the wheel; elsewhere it zooms the card.
    let over_scroll_area = ctx.data_mut(|d| d.remove_temp::<bool>(wheel_kept_id()));
    if over_scroll_area != Some(true) {
        let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
        if scroll != 0.0 {
            panels.zoom_by(kind, (scroll * 0.0011).clamp(-0.15, 0.15).exp());
        }
    }
}

/// Something under the pointer uses the wheel itself this frame: the card doesn't zoom.
pub fn keep_wheel(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(wheel_kept_id(), true));
}

fn wheel_kept_id() -> egui::Id {
    egui::Id::new("panel-wheel-kept")
}

/// A scrolling part of a card, at most `max_height` tall. While it has more to show and
/// the pointer is on it, it keeps the wheel (instead of zooming at the ends).
pub fn scroll_area(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    max_height: f32,
    add: impl FnOnce(&mut egui::Ui),
) {
    let out = egui::ScrollArea::vertical()
        .id_salt(id)
        .auto_shrink([false, true])
        .max_height(max_height)
        .show(ui, add);
    let scrolls = out.content_size.y > out.inner_rect.height() + 0.5;
    if scrolls && ui.rect_contains_pointer(out.inner_rect) {
        keep_wheel(ui.ctx());
    }
}

/// Whether the pointer is on (or dragging) something interactive on this card: a
/// button, a field, a slider, a scroll bar or an open popup, as opposed to bare paper
/// and text.
fn pointer_on_widget(ctx: &egui::Context) -> bool {
    if ctx.egui_is_using_pointer() || ctx.dragged_id().is_some() {
        return true;
    }
    let under: Vec<egui::Id> =
        ctx.interaction_snapshot(|i| i.contains_pointer.iter().copied().collect());
    under.into_iter().any(|id| {
        ctx.read_response(id)
            .is_some_and(|r| r.sense.senses_click() || r.sense.senses_drag())
    })
}

/// The egui context of a panel, for drawing it in its [`PanelPass`].
pub fn panel_ctx(
    contexts: &mut Query<(&PanelContext, &mut EguiContext)>,
    kind: PanelKind,
) -> Option<egui::Context> {
    contexts
        .iter_mut()
        .find(|(p, _)| p.0 == kind)
        .map(|(_, mut c)| c.get_mut().clone())
}
