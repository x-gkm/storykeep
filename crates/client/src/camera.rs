//! The camera orbits a point on the tabletop. Drag the table (left / middle button, or
//! one finger) or use WASD / arrow keys to pan; drag with the right button (or twist
//! two fingers, or Q / E) to turn around it and tilt; wheel or pinch to zoom, towards the
//! pointer while no box is open. It glides to whatever it is asked to [`FocusCamera`] on, keeping the angle it is looked from.
//!
//! Over a floating card only its widgets take the pointer: bare paper passes clicks and
//! drags on to the camera, and wheel scrolling nothing on the card used zooms (see
//! [`UiPointer`]).

use bevy::camera::ClearColorConfig;
use bevy::camera::visibility::RenderLayers;
use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll, MouseScrollUnit};
use bevy::input::touch::Touches;
use bevy::pbr::{DistanceFog, FogFalloff};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::render::view::Tonemapping;
use bevy::window::PrimaryWindow;
use bevy_egui::PrimaryEguiContext;

use crate::panels::{ON_TOP_LAYER, PanelKind, Panels, TOUCH_SLOP};
use crate::scene::{LOGIN_VIEW, environment_map, fog_color};
use crate::state::{AppState, Selection};
use crate::ui::UiPointer;

const MIN_DISTANCE: f32 = 0.8;
const MAX_DISTANCE: f32 = 18.0;
/// Default angle above the table (radians), like leaning over it.
pub const PITCH: f32 = 0.92;
/// How far the view can be tilted: from low over the table to straight down.
const MIN_PITCH: f32 = 0.3;
const MAX_PITCH: f32 = 1.5;
/// Radians per pixel of a right-button drag.
const TURN_SPEED: f32 = 0.006;
/// How far the view may wander from the middle of the table.
pub const PAN_LIMIT: f32 = 14.0;

#[derive(Component)]
pub struct OrbitCamera {
    pub target: Vec3,
    pub distance: f32,
    /// Turn around the target (radians); 0 looks along −Z.
    pub yaw: f32,
    /// Angle above the table.
    pub pitch: f32,
    current: View,
}

/// The eased view actually shown.
#[derive(Clone, Copy)]
struct View {
    target: Vec3,
    distance: f32,
    yaw: f32,
    pitch: f32,
}

impl OrbitCamera {
    /// The distance from the target actually shown (eased towards `distance`).
    pub fn shown_distance(&self) -> f32 {
        self.current.distance
    }

    /// From the target towards the eye, as shown (unit length).
    pub fn shown_direction(&self) -> Vec3 {
        let (sy, cy) = self.current.yaw.sin_cos();
        let (sp, cp) = self.current.pitch.sin_cos();
        Vec3::new(sy * cp, sp, cy * cp)
    }

    fn new(view: FocusCamera) -> Self {
        Self {
            target: view.target,
            distance: view.distance,
            yaw: 0.0,
            pitch: PITCH,
            current: View {
                target: view.target,
                distance: view.distance + 1.5,
                yaw: 0.0,
                pitch: PITCH,
            },
        }
    }
}

/// Glide the camera to look at `target` from `distance`.
#[derive(Message, Debug, Clone, Copy)]
pub struct FocusCamera {
    pub target: Vec3,
    pub distance: f32,
}

/// The systems reading pointer / keyboard input to move the camera.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct CameraInput;

/// Shared between camera input and picking so they don't fight over the pointer.
#[derive(Resource, Default)]
pub struct CameraControl {
    /// Something in the scene (an item, a box) is being dragged: don't pan or zoom.
    pub grabbed: bool,
    /// The current/last pan gesture moved the camera (so the release is not a "click").
    pub moved: bool,
    mouse_button: Option<MouseButton>,
    /// Where the mouse was last frame while dragging the table.
    mouse_at: Option<Vec2>,
    /// The fingers came down on a widget: they are not for the camera.
    touch_on_ui: bool,
    /// The card the fingers came down on: pinching zooms it.
    touch_panel: Option<PanelKind>,
    /// The finger moved too far for a tap (none keeps perfectly still).
    touch_moved: bool,
    /// Distance and angle between two fingers last frame.
    pinch: Option<(f32, f32)>,
}

pub struct CameraPlugin;

impl Plugin for CameraPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CameraControl>()
            .add_message::<FocusCamera>()
            .add_systems(Startup, spawn_camera)
            .add_systems(
                OnEnter(AppState::Login),
                |mut cam: Single<&mut OrbitCamera>| {
                    cam.target = LOGIN_VIEW.target;
                    cam.distance = LOGIN_VIEW.distance;
                    cam.yaw = 0.0;
                    cam.pitch = PITCH;
                },
            )
            .add_systems(
                Update,
                (
                    (apply_focus, mouse_input, touch_input, keyboard_input)
                        .in_set(CameraInput)
                        // The login screen's table can be looked around too.
                        .run_if(|s: Res<State<AppState>>| {
                            matches!(s.get(), AppState::Login | AppState::Room)
                        }),
                    apply_camera,
                )
                    .chain(),
            );
    }
}

fn spawn_camera(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    let main = commands
        .spawn((
            Camera3d::default(),
            environment_map(&mut images),
            Tonemapping::KhronosPbrNeutral,
            Transform::from_xyz(0.0, 3.0, 3.0).looking_at(Vec3::ZERO, Vec3::Y),
            // The far table fades into the dark room (`scene::fade_far_table` keeps it
            // just past what you look at).
            DistanceFog {
                color: fog_color(),
                falloff: FogFalloff::Linear {
                    start: 6.0,
                    end: 20.0,
                },
                ..default()
            },
            OrbitCamera::new(LOGIN_VIEW),
        ))
        .id();
    // The floating cards are part of the scene (a box or its lid can hide them). This
    // second camera draws only the cards kept over the scene (the login card, see
    // `PanelKind::on_top`) and hosts the screen UI (logo, menu, toasts), drawn last, on
    // top of everything.
    commands.spawn((
        Camera3d::default(),
        Camera {
            order: 1,
            clear_color: ClearColorConfig::None,
            ..default()
        },
        Tonemapping::None,
        RenderLayers::layer(ON_TOP_LAYER),
        PrimaryEguiContext,
        Transform::default(),
        ChildOf(main),
    ));
}

/// Table seen per screen pixel at the target, for each unit of distance: at this speed the
/// table stays under the pointer dragging it, whatever the size of the window.
fn drag_speed(projection: &Projection, window: &Window) -> f32 {
    let fov = match projection {
        Projection::Perspective(p) => p.fov,
        _ => std::f32::consts::FRAC_PI_4,
    };
    2.0 * (fov * 0.5).tan() / window.height().max(1.0)
}

/// Moves the target along the table by `delta` screen pixels, at `speed` per pixel for
/// each unit of distance.
fn pan_delta(cam: &mut OrbitCamera, delta: Vec2, speed: f32) {
    let speed = cam.distance * speed;
    // Screen right and "towards the viewer" flattened onto the table.
    let right = Vec3::new(cam.yaw.cos(), 0.0, -cam.yaw.sin());
    let back = Vec3::new(cam.yaw.sin(), 0.0, cam.yaw.cos());
    let t = cam.target + (right * -delta.x + back * (-delta.y / cam.pitch.sin().max(0.2))) * speed;
    cam.target = on_table(t);
}

/// Keeps a target from wandering off the table.
fn on_table(t: Vec3) -> Vec3 {
    let flat = Vec2::new(t.x, t.z).clamp_length_max(PAN_LIMIT);
    Vec3::new(flat.x, t.y, flat.y)
}

/// Turns around the target by `delta` screen pixels (right-button drag).
fn turn_delta(cam: &mut OrbitCamera, delta: Vec2) {
    cam.yaw -= delta.x * TURN_SPEED;
    cam.pitch = (cam.pitch + delta.y * TURN_SPEED).clamp(MIN_PITCH, MAX_PITCH);
}

/// Zooms by `factor` (< 1 = in). `anchor` (level with the target) stays where it is on
/// screen; without one, the target does.
fn zoom(cam: &mut OrbitCamera, factor: f32, anchor: Option<Vec3>) {
    let was = cam.distance;
    cam.distance = (was * factor).clamp(MIN_DISTANCE, MAX_DISTANCE);
    if let Some(anchor) = anchor {
        cam.target = on_table(anchor + (cam.target - anchor) * (cam.distance / was));
    }
}

/// What zooming by `lines` of the wheel (positive = in) does to the distance. As much in
/// as out: the same scrolling back returns to the same view.
fn zoom_factor(lines: f32) -> f32 {
    (-0.1 * lines.clamp(-10.0, 10.0)).exp()
}

/// CSS pixels of wheel scrolling that count as a line (browsers send 100 or so a notch).
const PIXELS_PER_LINE: f32 = 60.0;

/// The wheel's movement this frame in lines, up = positive. The browser backend gives
/// physical pixels: without the scale factor, a display scaled to 150 % would zoom half as
/// fast again.
pub fn wheel_lines(scroll: &AccumulatedMouseScroll, window: &Window) -> f32 {
    match scroll.unit {
        MouseScrollUnit::Line => scroll.delta.y,
        MouseScrollUnit::Pixel => scroll.delta.y / (PIXELS_PER_LINE * window.scale_factor()),
    }
}

/// What a camera gesture is about, besides the pointer itself.
#[derive(SystemParam)]
struct Aim<'w, 's> {
    window: Single<'w, 's, &'static Window, With<PrimaryWindow>>,
    camera: Single<
        'w,
        's,
        (
            &'static Camera,
            &'static GlobalTransform,
            &'static Projection,
        ),
        With<OrbitCamera>,
    >,
    state: Res<'w, State<AppState>>,
    selection: Res<'w, Selection>,
}

impl Aim<'_, '_> {
    fn drag_speed(&self) -> f32 {
        drag_speed(self.camera.2, &self.window)
    }

    /// The point zoomed towards for a pointer at `screen`: what is under it, level with
    /// the target. `None` = the middle of the view: with a box open (its cards are placed
    /// around it there), on the login screen, or when pointing past the table.
    fn zoom_anchor(&self, cam: &OrbitCamera, screen: Vec2) -> Option<Vec3> {
        if *self.state.get() != AppState::Room || self.selection.selected.is_some() {
            return None;
        }
        let (camera, gt, _) = *self.camera;
        let dir = *camera.viewport_to_world(gt, screen).ok()?.direction;
        // From where the camera is heading, not where it has glided to so far, so that
        // quick notches add up right.
        let (sy, cy) = cam.yaw.sin_cos();
        let (sp, cp) = cam.pitch.sin_cos();
        let up = sp * cam.distance;
        let eye = cam.target + Vec3::new(sy * cp, sp, cy * cp) * cam.distance;
        let far = up / -dir.y;
        (dir.y < 0.0 && far < cam.distance * 3.0).then(|| eye + dir * far)
    }
}

fn apply_focus(mut requests: MessageReader<FocusCamera>, mut cam: Single<&mut OrbitCamera>) {
    let Some(f) = requests.read().last().copied() else {
        return;
    };
    cam.target = f.target;
    cam.distance = f.distance.clamp(MIN_DISTANCE, MAX_DISTANCE);
}

fn mouse_input(
    buttons: Res<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    scroll: Res<AccumulatedMouseScroll>,
    ui: Res<UiPointer>,
    aim: Aim,
    mut control: ResMut<CameraControl>,
    mut cam: Single<&mut OrbitCamera>,
) {
    let cursor = aim.window.cursor_position();
    for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
        if buttons.just_pressed(button) && control.mouse_button.is_none() {
            control.moved = false;
            if !ui.over_ui && !control.grabbed {
                control.mouse_button = Some(button);
                control.mouse_at = cursor;
            }
        }
    }
    if let Some(button) = control.mouse_button {
        if !buttons.pressed(button) {
            control.mouse_button = None;
        } else if !control.grabbed {
            // The table follows the cursor itself (raw motion comes in physical pixels).
            let delta = match button {
                MouseButton::Right => motion.delta,
                _ => cursor
                    .zip(control.mouse_at)
                    .map_or(Vec2::ZERO, |(now, was)| now - was),
            };
            if delta.length() > 0.5 {
                control.moved = true;
            }
            if delta == Vec2::ZERO {
            } else if button == MouseButton::Right {
                turn_delta(&mut cam, delta);
            } else {
                pan_delta(&mut cam, delta, aim.drag_speed());
            }
        }
        if cursor.is_some() {
            control.mouse_at = cursor;
        }
    }

    if control.grabbed {
        // The wheel belongs to whatever is held (it turns a box being moved).
        return;
    }
    // Over a card the wheel is the card's: it scrolls or zooms it (`panels::card`).
    if ui.panel.is_some() || ui.over_ui {
        return;
    }
    let lines = wheel_lines(&scroll, &aim.window);
    if lines != 0.0 {
        let anchor = cursor.and_then(|c| aim.zoom_anchor(&cam, c));
        zoom(&mut cam, zoom_factor(lines), anchor);
    }
}

fn touch_input(
    touches: Res<Touches>,
    ui: Res<UiPointer>,
    aim: Aim,
    mut control: ResMut<CameraControl>,
    mut panels: ResMut<Panels>,
    mut cam: Single<&mut OrbitCamera>,
) {
    if touches.any_just_pressed() {
        // A second finger continues the gesture: lifting it is no click either.
        if touches.iter().count() == 1 {
            control.moved = false;
            control.touch_on_ui = ui.over_ui;
            control.touch_panel = ui.panel;
            control.touch_moved = false;
        }
        control.pinch = None;
    }
    let mut active: Vec<_> = touches.iter().collect();
    // Always in the same order, or the angle between two of them would jump about.
    active.sort_by_key(|t| t.id());
    if active.is_empty() {
        control.touch_on_ui = false;
        control.pinch = None;
        return;
    }
    // Whether there is a widget under the finger shows once the card was drawn with it.
    if !control.touch_moved
        && active.len() == 1
        && control.touch_panel.is_some_and(|k| panels.captures_pointer(k))
    {
        control.touch_on_ui = true;
    }
    if control.touch_on_ui || control.grabbed {
        return;
    }
    match active.as_slice() {
        [t] => {
            control.pinch = None;
            let d = t.delta();
            if t.distance().length() > TOUCH_SLOP {
                control.touch_moved = true;
            }
            if !control.touch_moved {
                return;
            }
            control.moved = true;
            pan_delta(&mut cam, d, aim.drag_speed());
        }
        [a, b, ..] => {
            // Pinch to zoom, twist to turn; both fingers up or down tilt, sideways pan.
            let span = b.position() - a.position();
            let (dist, angle) = (span.length(), span.y.atan2(span.x));
            if let Some(kind) = control.touch_panel {
                if let Some((was, _)) = control.pinch
                    && was > 1.0
                {
                    panels.zoom_by(kind, dist / was);
                }
                control.pinch = Some((dist, angle));
                control.moved = true;
                return;
            }
            if let Some((prev_dist, prev_angle)) = control.pinch
                && dist > 1.0
            {
                let middle = (a.position() + b.position()) * 0.5;
                let anchor = aim.zoom_anchor(&cam, middle);
                zoom(&mut cam, prev_dist / dist, anchor);
                let twist = (angle - prev_angle + std::f32::consts::PI)
                    .rem_euclid(std::f32::consts::TAU)
                    - std::f32::consts::PI;
                cam.yaw += twist;
            }
            control.pinch = Some((dist, angle));
            control.moved = true;
            let both = (a.delta() + b.delta()) * 0.5;
            // (Only if they go the same way: a pinch upright isn't a tilt.)
            if a.delta().y * b.delta().y > 0.0 {
                turn_delta(&mut cam, Vec2::new(0.0, both.y));
            }
            pan_delta(&mut cam, Vec2::new(both.x, 0.0), aim.drag_speed());
        }
        [] => {}
    }
}

/// WASD / arrow keys pan and Q / E turn, unless a text field has the keyboard.
fn keyboard_input(
    keys: Res<ButtonInput<KeyCode>>,
    ui: Res<UiPointer>,
    time: Res<Time>,
    mut cam: Single<&mut OrbitCamera>,
) {
    if ui.wants_keyboard {
        return;
    }
    let held = |a: KeyCode, b: KeyCode| keys.pressed(a) || keys.pressed(b);
    let mut dir = Vec2::ZERO;
    if held(KeyCode::KeyA, KeyCode::ArrowLeft) {
        dir.x -= 1.0;
    }
    if held(KeyCode::KeyD, KeyCode::ArrowRight) {
        dir.x += 1.0;
    }
    if held(KeyCode::KeyW, KeyCode::ArrowUp) {
        dir.y -= 1.0;
    }
    if held(KeyCode::KeyS, KeyCode::ArrowDown) {
        dir.y += 1.0;
    }
    if dir != Vec2::ZERO {
        // About 0.8 × distance per second.
        let step = dir.normalize() * time.delta_secs();
        pan_delta(&mut cam, -step, 0.8);
    }
    let mut turn = 0.0;
    if keys.pressed(KeyCode::KeyQ) {
        turn -= 1.0;
    }
    if keys.pressed(KeyCode::KeyE) {
        turn += 1.0;
    }
    if turn != 0.0 {
        cam.yaw += turn * time.delta_secs() * 1.4;
    }
}

/// Moves the camera to the eased view; cards that keep to the screen are placed after.
pub fn apply_camera(time: Res<Time>, mut q: Single<(&mut OrbitCamera, &mut Transform)>) {
    let (cam, transform) = &mut *q;
    let k = 1.0 - (-time.delta_secs() * 7.0).exp();
    let c = cam.current;
    let current = View {
        target: c.target.lerp(cam.target, k),
        distance: c.distance + (cam.distance - c.distance) * k,
        yaw: c.yaw + (cam.yaw - c.yaw) * k,
        pitch: c.pitch + (cam.pitch - c.pitch) * k,
    };
    cam.current = current;
    let (sy, cy) = current.yaw.sin_cos();
    let (sp, cp) = current.pitch.sin_cos();
    // `MAX_PITCH` stays short of straight down, so `Y` is always a usable "up".
    let offset = Vec3::new(sy * cp, sp, cy * cp) * current.distance;
    let next =
        Transform::from_translation(current.target + offset).looking_at(current.target, Vec3::Y);
    if **transform != next {
        **transform = next;
    }
}
