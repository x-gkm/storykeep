//! The floating card of the opened box (tabs: add / customize / share, plus the item
//! picked up inside the box), the appearance editor with live preview, debounced
//! saving, box creation and deletion.

use std::collections::HashMap;

use bevy::camera::primitives::Aabb;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_egui::{EguiContext, egui};
use storykeep_shared::{
    Appearance, BoxPlacement, BoxRole, BoxStyle, CreateBoxRequest, MemoryBox, Rgba, ServerEvent,
    UpdateBoxRequest, limits,
};
use uuid::Uuid;

use crate::api::{Api, ApiReply};
use crate::boxes::{BoxEntities, BoxLayout, Renaming, approach, box_view, dims_of};
use crate::capsule::{self, CapsuleTab};
use crate::camera::{OrbitCamera, apply_camera};
use crate::items::{self, ItemsUi};
use crate::lang::{t, tf};
use crate::panels::{
    self, PanelContext, PanelKind, PanelPass, PanelPlacement, Panels, card, panel_ctx,
};
use crate::people::{self, SharingUi};
use crate::state::{AppState, OpenBox, Room, Selection, Session, Toasts};
use crate::ui::{more_menu, muted, palette, primary_button, rename_title, small_caps, title};

/// Wait this long after the last edit before sending a `PATCH`.
const SAVE_DEBOUNCE_SECS: f64 = 0.6;

/// Boxes with unsaved edits (box id → time of last edit), plus request sequencing so
/// late replies never overwrite newer local edits.
#[derive(Resource, Default)]
pub struct PendingSaves {
    dirty: HashMap<Uuid, f64>,
    /// What I changed and the server hasn't confirmed: only that is sent, so somebody
    /// else editing the same box keeps their changes.
    changed: HashMap<Uuid, Changed>,
    /// Boxes that could not be saved so far, and how long to wait before the next try.
    failed: HashMap<Uuid, f64>,
    seq: u64,
    latest_sent: HashMap<Uuid, u64>,
}

/// Which parts of a box were edited.
#[derive(Default, Clone, Copy)]
struct Changed {
    name: bool,
    style: bool,
    appearance: bool,
}

impl PendingSaves {
    pub fn mark(&mut self, old: &MemoryBox, new: &MemoryBox, now: f64) {
        self.dirty.insert(new.id, now);
        let c = self.changed.entry(new.id).or_default();
        c.name |= old.name != new.name;
        c.style |= old.style != new.style;
        c.appearance |= old.appearance != new.appearance;
    }

    /// The last try to save it failed; there will be another.
    fn is_failing(&self, id: Uuid) -> bool {
        self.failed.contains_key(&id)
    }

    pub fn is_saving(&self, id: Uuid) -> bool {
        self.dirty.contains_key(&id) || self.latest_sent.contains_key(&id)
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Tab {
    #[default]
    Add,
    Customize,
    Sharing,
    Capsule,
}

#[derive(Resource)]
struct EditorUi {
    tab: Tab,
    confirm_delete: Option<Uuid>,
    /// Asked the server to delete (or take off my table) this box.
    deleting: Option<Uuid>,
}

impl Default for EditorUi {
    fn default() -> Self {
        Self {
            tab: Tab::Add,
            confirm_delete: None,
            deleting: None,
        }
    }
}

pub struct EditorPlugin;

impl Plugin for EditorPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PendingSaves>()
            .init_resource::<EditorUi>()
            .init_resource::<CapsuleTab>()
            .add_systems(OnEnter(AppState::Login), |mut p: ResMut<PendingSaves>| {
                *p = PendingSaves::default();
            })
            .add_systems(
                Update,
                (flush_saves, handle_save_replies, apply_live_box_updates)
                    .run_if(in_state(AppState::Room)),
            )
            .add_systems(
                Update,
                (
                    place_box_card.after(apply_camera),
                    place_welcome_card,
                )
                    .run_if(in_state(AppState::Room)),
            )
            .add_systems(OnExit(AppState::Room), |mut p: ResMut<Panels>| {
                p.hide(PanelKind::Box);
                p.hide(PanelKind::Welcome);
            })
            .add_systems(PanelPass(PanelKind::Box), box_card)
            .add_systems(PanelPass(PanelKind::Welcome), welcome_card);
    }
}

// ---------------------------------------------------------------------------------------
// Saving
// ---------------------------------------------------------------------------------------

fn validate_box(b: &MemoryBox) -> Result<(), &'static str> {
    let name = b.name.trim().chars().count();
    if name == 0 {
        return Err("Give the box a name");
    }
    if name > limits::BOX_NAME_MAX {
        return Err("Name is too long");
    }
    b.appearance.validate()
}

fn flush_saves(time: Res<Time>, mut pending: ResMut<PendingSaves>, room: Res<Room>, api: Res<Api>) {
    let now = time.elapsed_secs_f64();
    let due: Vec<Uuid> = pending
        .dirty
        .iter()
        .filter(|(_, t)| now - **t >= SAVE_DEBOUNCE_SECS)
        .map(|(id, _)| *id)
        .collect();
    for id in due {
        pending.dirty.remove(&id);
        let Some(b) = room.get(id).filter(|b| b.role.can_edit()) else {
            pending.changed.remove(&id);
            continue;
        };
        // Invalid drafts (e.g. empty name) simply wait for the next valid edit.
        if validate_box(b).is_err() {
            continue;
        }
        pending.seq += 1;
        let seq = pending.seq;
        pending.latest_sent.insert(id, seq);
        let c = pending.changed.get(&id).copied().unwrap_or_default();
        api.update_box(
            id,
            seq,
            &UpdateBoxRequest {
                name: c.name.then(|| b.name.trim().to_owned()),
                style: c.style.then_some(b.style),
                appearance: c.appearance.then(|| b.appearance.clone()),
            },
        );
    }
}

fn handle_save_replies(
    mut replies: MessageReader<ApiReply>,
    mut pending: ResMut<PendingSaves>,
    mut room: ResMut<Room>,
    mut toasts: ResMut<Toasts>,
    mut editor: ResMut<EditorUi>,
    time: Res<Time>,
    api: Res<Api>,
) {
    for reply in replies.read() {
        if matches!(reply, ApiReply::BoxDeleted { .. } | ApiReply::BoxLeft { .. }) {
            editor.deleting = None;
        }
        let ApiReply::BoxSaved { id, seq, result } = reply else {
            continue;
        };
        let is_latest = pending.latest_sent.get(id) == Some(seq);
        if is_latest {
            pending.latest_sent.remove(id);
        }
        match result {
            Ok(saved) => {
                pending.failed.remove(id);
                // Only adopt the server copy if nothing was edited since.
                if is_latest && !pending.dirty.contains_key(id) {
                    pending.changed.remove(id);
                    let Some(b) = room.get_mut(*id) else {
                        continue;
                    };
                    // Where it stands and what lies on its lid are saved separately (and
                    // may be mid-drag).
                    let placement = b.placement;
                    let on_lid = std::mem::take(&mut b.on_lid);
                    *b = saved.clone();
                    b.placement = placement;
                    b.on_lid = on_lid;
                }
            }
            Err(e) => {
                // The network or the server for a moment: try again, the card says so.
                if e.status == 0 || e.status >= 500 {
                    let wait = pending.failed.get(id).map_or(2.0, |w| (w * 2.0).min(30.0));
                    pending.failed.insert(*id, wait);
                    pending
                        .dirty
                        .entry(*id)
                        .or_insert(time.elapsed_secs_f64() + wait - SAVE_DEBOUNCE_SECS);
                    continue;
                }
                pending.failed.remove(id);
                toasts.error(tf("Could not save the box: {}", &[e]));
                // Not allowed any more, or gone: show what is really there.
                if matches!(e.status, 403 | 404) {
                    pending.dirty.remove(id);
                    pending.changed.remove(id);
                    api.load_boxes();
                }
            }
        }
    }
}

/// A box renamed or restyled by its owner or an editor (or me, in another tab; see
/// `live`). What I changed myself and isn't saved yet stays as I have it.
fn apply_live_box_updates(
    mut replies: MessageReader<ApiReply>,
    pending: Res<PendingSaves>,
    mut room: ResMut<Room>,
) {
    for reply in replies.read() {
        if let ApiReply::Live(ServerEvent::BoxUpdated { memory_box: new }) = reply
            && let Some(b) = room.get_mut(new.id)
        {
            let mine = pending.changed.get(&new.id).copied().unwrap_or_default();
            if !mine.name {
                b.name.clone_from(&new.name);
            }
            if !mine.style {
                b.style = new.style;
            }
            if !mine.appearance {
                b.appearance.clone_from(&new.appearance);
            }
            b.updated_at = new.updated_at;
        }
    }
}

/// Request for a new box: a fresh name, a muted metal tint, and the next style.
pub fn new_box_request(room: &Room) -> CreateBoxRequest {
    const TINTS: [Rgba; 6] = [
        Rgba::rgb(0.74, 0.73, 0.71),
        Rgba::rgb(0.55, 0.42, 0.34),
        Rgba::rgb(0.44, 0.50, 0.55),
        Rgba::rgb(0.72, 0.60, 0.42),
        Rgba::rgb(0.48, 0.52, 0.44),
        Rgba::rgb(0.58, 0.44, 0.46),
    ];
    let n = room
        .boxes
        .iter()
        .filter(|b| b.role == BoxRole::Owner)
        .count();
    CreateBoxRequest {
        name: tf("Memory box {}", &[&(n + 1)]),
        style: BoxStyle::ALL[n % BoxStyle::ALL.len()],
        appearance: Appearance {
            base_color: TINTS[n % TINTS.len()],
            // Satin pewter, like an old keepsake tin.
            metallic: 0.6,
            roughness: 0.48,
            ..default()
        },
    }
}

// ---------------------------------------------------------------------------------------
// The box card
// ---------------------------------------------------------------------------------------

/// The card floats to the right of the opened box, keeping its size on screen and out
/// of the box's way.
fn place_box_card(
    selection: Res<Selection>,
    room: Res<Room>,
    layout: Res<BoxLayout>,
    beside: CardsBeside,
    focus: Res<crate::contents::ItemFocus>,
    mut slide: Local<f32>,
    mut panels: ResMut<Panels>,
) {
    let placed = selection
        .selected
        // On a phone there is room for one card: that of the item in hand comes first.
        .filter(|_| focus.selected.is_none() || !panels::is_narrow(beside.camera.0))
        .and_then(|id| Some((room.get(id)?, layout.position(id)?)));
    match placed {
        Some((b, at)) => {
            let placement = beside.place(b, at, PanelKind::Box, 1.0, &panels, &mut slide);
            panels.show(PanelKind::Box, placement);
        }
        None => {
            *slide = 0.0;
            panels.hide(PanelKind::Box);
        }
    }
}

/// Size of the box card relative to the scene.
pub const BOX_CARD_SCALE: f32 = 0.8;

/// Where the card of box `b` (standing at `at`) floats: to its right.
pub fn box_card_placement(b: &MemoryBox, at: Vec3) -> PanelPlacement {
    beside_box(b, at, PanelKind::Box, 1.0)
}

/// A card `placement` beside the open box `b` (standing at `at`), kept where and as big
/// as it looks from the view that frames the box ([`box_view`]) however close you look,
/// so the box can be inspected up close with its cards still at hand.
///
/// Seen from an eye scaled towards it, a scaled-down card looks the same: the card is
/// moved and scaled by `k` towards an eye at the camera's distance from the box's
/// framing point, from the framing eye. Panning still moves the cards with the box.
pub fn on_screen(
    placement: PanelPlacement,
    b: &MemoryBox,
    at: Vec3,
    camera: &OrbitCamera,
) -> PanelPlacement {
    let view = box_view(b, at);
    let distance = camera.shown_distance();
    let k = distance / view.distance;
    let towards_eye = camera.shown_direction();
    let framing_eye = view.target + towards_eye * view.distance;
    let eye = view.target + towards_eye * distance;
    PanelPlacement {
        position: eye + (placement.position - framing_eye) * k,
        scale: placement.scale * k,
        ..placement
    }
}

/// What placing the cards beside the open box needs: they keep their size and place on
/// screen as you zoom ([`on_screen`]) and slide out of the way of the box.
#[derive(SystemParam)]
pub struct CardsBeside<'w, 's> {
    camera: Single<
        'w,
        's,
        (
            &'static Camera,
            &'static Transform,
            &'static OrbitCamera,
        ),
    >,
    entities: Res<'w, BoxEntities>,
    children: Query<'w, 's, &'static Children>,
    bounds: Query<'w, 's, (&'static GlobalTransform, &'static Aabb)>,
    time: Res<'w, Time>,
}

impl CardsBeside<'_, '_> {
    /// The card of `kind` beside box `b` (standing at `at`) on `side` (as in
    /// [`beside_box`]), moved out sideways while it would cover the box on screen.
    /// `slide` (world units along the screen) eases between frames.
    pub fn place(
        &self,
        b: &MemoryBox,
        at: Vec3,
        kind: PanelKind,
        side: f32,
        panels: &Panels,
        slide: &mut f32,
    ) -> PanelPlacement {
        let (_, eye, camera) = *self.camera;
        let placement = on_screen(beside_box(b, at, kind, side), b, at, camera);
        let target = self
            .clearance(&placement, kind, side, b.id, panels)
            .unwrap_or(0.0);
        *slide = approach(*slide, target, self.time.delta_secs(), 10.0);
        PanelPlacement {
            position: placement.position + eye.right() * *slide,
            ..placement
        }
    }

    /// How far (world units along the screen's x) the card at `placement` has to move
    /// out towards `side` so it doesn't cover box `box_id` on screen (the whole box, its
    /// open lid and the notes and photos in and on it), as far as the screen has room.
    fn clearance(
        &self,
        placement: &PanelPlacement,
        kind: PanelKind,
        side: f32,
        box_id: Uuid,
        panels: &Panels,
    ) -> Option<f32> {
        /// Room left between the card and the box (pixels).
        const GAP: f32 = 12.0;
        let (camera, eye, _) = *self.camera;
        // The camera as placed this frame (its `GlobalTransform` is a frame behind).
        let view = GlobalTransform::from(*eye);
        let screen = |p: Vec3| camera.world_to_viewport(&view, p).ok();
        let root = self.entities.root(box_id)?;
        let mut boxed = Rect::EMPTY;
        for e in std::iter::once(root).chain(self.children.iter_descendants(root)) {
            let Ok((tf, aabb)) = self.bounds.get(e) else {
                continue;
            };
            let (center, half) = (Vec3::from(aabb.center), Vec3::from(aabb.half_extents));
            for i in 0..8 {
                let corner = Vec3::new(
                    if i & 1 == 0 { -1.0 } else { 1.0 },
                    if i & 2 == 0 { -1.0 } else { 1.0 },
                    if i & 4 == 0 { -1.0 } else { 1.0 },
                );
                if let Some(p) = screen(tf.transform_point(center + half * corner)) {
                    boxed = boxed.union_point(p);
                }
            }
        }
        if boxed.is_empty() {
            return None;
        }
        let boxed = boxed.inflate(GAP);
        let extent = panels.card_extent(kind)?;
        let turn = eye.rotation * Quat::from_rotation_y(placement.turn);
        let mut card = Rect::EMPTY;
        for corner in [
            extent.min,
            extent.max,
            Vec2::new(extent.min.x, extent.max.y),
            Vec2::new(extent.max.x, extent.min.y),
        ] {
            card = card.union_point(screen(
                placement.position + turn * (corner.extend(0.0) * placement.scale),
            )?);
        }
        if boxed.intersect(card).is_empty() {
            return Some(0.0);
        }
        // Not off the screen, though: close up, a card would be cut off or gone. It covers
        // the edge of the box instead.
        let width = camera.logical_viewport_size()?.x;
        let dx = if side > 0.0 {
            let room = (width - GAP - card.max.x).max(0.0);
            (boxed.max.x - card.min.x).min(room)
        } else {
            let room = (card.min.x - GAP).max(0.0);
            (boxed.min.x - card.max.x).max(-room)
        };
        let anchor = screen(placement.position)?;
        let per_unit = screen(placement.position + *eye.right())?.x - anchor.x;
        (per_unit.abs() > 1e-3).then_some(dx / per_unit)
    }
}

/// A card of `kind` floating beside box `b` (standing at `at`), to its right
/// (`side == 1.0`) or left (`-1.0`), turned a little towards the box.
pub fn beside_box(b: &MemoryBox, at: Vec3, kind: PanelKind, side: f32) -> PanelPlacement {
    let d = dims_of(b);
    let card_w = PanelPlacement::world_width(kind, BOX_CARD_SCALE);
    // Half the room the (possibly turned) box takes up along x.
    let (s, c) = b.placement.map_or(0.0, |p| p.rotation).sin_cos();
    let half_x = (c.abs() * d.width + s.abs() * d.depth) * 0.5;
    PanelPlacement {
        // Top edge level with the open lid.
        position: at
            + Vec3::new(
                side * (half_x + card_w * 0.5 + 0.12),
                1.15,
                d.depth * 0.25 - 0.45,
            ),
        scale: BOX_CARD_SCALE,
        turn: -0.18 * side,
    }
}

fn box_card(
    mut contexts: Query<(&PanelContext, &mut EguiContext)>,
    mut panels: ResMut<Panels>,
    mut selection: ResMut<Selection>,
    mut room: ResMut<Room>,
    open: Res<OpenBox>,
    mut editor: ResMut<EditorUi>,
    mut pending: ResMut<PendingSaves>,
    mut items_ui: ItemsUi,
    mut sharing_ui: SharingUi,
    api: Res<Api>,
    session: Res<Session>,
    presence: Res<crate::presence::Presence>,
    mut capsule_tab: ResMut<CapsuleTab>,
    mut renaming: ResMut<Renaming>,
    time: Res<Time>,
) {
    if !panels.is_shown(PanelKind::Box) {
        return;
    }
    let Some(id) = selection.selected else {
        return;
    };
    let Some(original) = room.get(id).cloned() else {
        return;
    };
    let Some(ctx) = panel_ctx(&mut contexts, PanelKind::Box) else {
        return;
    };
    let is_owner = original.role == BoxRole::Owner;
    let allowed = match editor.tab {
        Tab::Add => true,
        Tab::Customize => original.role.can_edit(),
        Tab::Sharing | Tab::Capsule => is_owner,
    };
    if !allowed {
        editor.tab = Tab::Add;
    }
    let mut draft = original.clone();
    let mut close = false;
    let mut place: Option<Option<BoxPlacement>> = None;

    card(&ctx, &mut panels, PanelKind::Box, |ui| {
        ui.horizontal(|ui| {
            if renaming.is(id) {
                if let Some(name) = renaming.field(ui, 24.0) {
                    draft.name = name;
                }
            } else if original.role.can_edit() {
                if rename_title(ui, &original.name, 27.0, palette::INK, 300.0) {
                    renaming.start(id, &original.name);
                }
            } else {
                title(ui, &original.name);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                if ui
                    .add(egui::Button::new("\u{00d7}").frame(false))
                    .on_hover_text(t("Close the box"))
                    .clicked()
                {
                    close = true;
                }
                more_menu(ui, |ui| {
                    // Where it stands on my table (anyone with the box arranges their own).
                    if original.placement.is_some() && ui.button(t("To the middle")).clicked() {
                        place = Some(None);
                    }
                    if original.role.can_add()
                        && !original.is_sealed()
                        && ui.button(t("Recently deleted")).clicked()
                    {
                        editor.tab = Tab::Add;
                        items::open_trash(&original, &mut items_ui);
                    }
                    if !is_owner
                        && ui
                            .button(
                                egui::RichText::new(t("Remove from my table\u{2026}"))
                                    .color(palette::ERROR),
                            )
                            .clicked()
                    {
                        editor.confirm_delete = Some(id);
                    }
                    ui.label(
                        muted(t("Drag the box to move it \u{00b7} turn it by the brass knob"))
                            .small(),
                    );
                });
            });
        });
        let subtitle = if is_owner {
            t("Your memory box").to_owned()
        } else if original.role.can_edit() {
            tf("Shared by {}", &[&original.owner.display_name])
        } else {
            tf(
                "Shared by {} \u{00b7} {}",
                &[&original.owner.display_name, &t(original.role.label())],
            )
        };
        ui.horizontal(|ui| {
            small_caps(ui, &subtitle);
            if pending.is_failing(id) {
                ui.label(
                    egui::RichText::new(t("not saved yet, trying again\u{2026}"))
                        .small()
                        .color(palette::ERROR),
                );
            } else if pending.is_saving(id) {
                ui.label(muted(t("saving\u{2026}")).small());
            }
        });
        if let Some(here) = presence.line(id, &session) {
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(egui::vec2(8.0, 12.0), egui::Sense::hover());
                ui.painter()
                    .circle_filled(dot.center(), 4.0, egui::Color32::from_rgb(92, 138, 72));
                ui.label(egui::RichText::new(here).small());
            });
        }
        ui.add_space(6.0);

        if original.role.can_edit() {
            ui.horizontal(|ui| {
                let e = &mut *editor;
                if ui
                    .selectable_value(&mut e.tab, Tab::Add, t("Add"))
                    .clicked()
                {
                    items::close_trash(&mut items_ui);
                }
                ui.selectable_value(&mut e.tab, Tab::Customize, t("Customize"));
                if is_owner {
                    ui.selectable_value(&mut e.tab, Tab::Sharing, t("Share"));
                    if !original.is_sealed() {
                        ui.selectable_value(&mut e.tab, Tab::Capsule, t("Capsule"));
                    }
                }
            });
        }
        ui.separator();
        // Only the long Customize tab scrolls; the rest of the card always fits.
        match editor.tab {
            Tab::Add | Tab::Capsule if original.is_sealed() => {
                if let Some(seal) = &original.seal {
                    capsule::sealed_box_ui(ui, &original, seal, &api);
                }
            }
            Tab::Capsule => capsule::tab_ui(ui, &original, &mut capsule_tab, &api),
            Tab::Add => items::add_ui(ui, &original, &open, &mut items_ui),
            Tab::Customize => panels::scroll_area(ui, "customize", 340.0, |ui| {
                customize_ui(ui, &mut draft, &mut editor, &api)
            }),
            Tab::Sharing => people::sharing_ui(ui, &original, open.detail_for(id), &mut sharing_ui),
        }
        if !is_owner
            && editor.confirm_delete == Some(id)
            && let Some(me) = session.my_id()
        {
            ui.add_space(10.0);
            ui.separator();
            leave_ui(ui, &original, me, &mut editor, &api);
        }
    });

    // Live preview: the 3D box follows the draft immediately; saving is debounced
    // (and waits for a valid state, see `flush_saves`).
    if draft != original {
        pending.mark(&original, &draft, time.elapsed_secs_f64());
        if let Some(b) = room.get_mut(id) {
            *b = draft;
        }
    }
    if let Some(placement) = place
        && let Some(b) = room.get_mut(id)
    {
        b.placement = placement;
        *room.placing.entry(id).or_default() += 1;
        api.place_box(id, placement.as_ref());
    }
    if close {
        selection.selected = None;
    }
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(6.0);
    ui.label(egui::RichText::new(title).strong().color(palette::ACCENT));
}

fn rgba_to_u8(c: Rgba) -> [u8; 3] {
    [c.r, c.g, c.b].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn color_row(ui: &mut egui::Ui, label: &str, color: &mut Rgba) {
    ui.horizontal(|ui| {
        let mut rgb = rgba_to_u8(*color);
        if ui.color_edit_button_srgb(&mut rgb).changed() {
            color.r = rgb[0] as f32 / 255.0;
            color.g = rgb[1] as f32 / 255.0;
            color.b = rgb[2] as f32 / 255.0;
        }
        ui.label(label);
    });
}

fn slider(ui: &mut egui::Ui, value: &mut f32, range: std::ops::RangeInclusive<f32>, text: &str) {
    ui.add(egui::Slider::new(value, range).text(text).fixed_decimals(2));
}

struct Preset {
    name: &'static str,
    metallic: f32,
    roughness: f32,
    reflectance: f32,
    clearcoat: f32,
}

const PRESETS: [Preset; 5] = [
    Preset {
        name: "Polished",
        metallic: 1.0,
        roughness: 0.18,
        reflectance: 0.5,
        clearcoat: 0.0,
    },
    Preset {
        name: "Brushed",
        metallic: 1.0,
        roughness: 0.5,
        reflectance: 0.5,
        clearcoat: 0.0,
    },
    Preset {
        name: "Weathered",
        metallic: 0.8,
        roughness: 0.8,
        reflectance: 0.4,
        clearcoat: 0.0,
    },
    Preset {
        name: "Painted tin",
        metallic: 0.0,
        roughness: 0.45,
        reflectance: 0.5,
        clearcoat: 0.6,
    },
    Preset {
        name: "Enamel",
        metallic: 0.0,
        roughness: 0.25,
        reflectance: 0.5,
        clearcoat: 1.0,
    },
];

/// Edits `b` in place; ranges mirror `Appearance::validate` exactly.
fn customize_ui(ui: &mut egui::Ui, b: &mut MemoryBox, editor: &mut EditorUi, api: &Api) {
    section(ui, t("Style"));
    ui.horizontal_wrapped(|ui| {
        for style in BoxStyle::ALL {
            ui.selectable_value(&mut b.style, style, t(style.label()));
        }
    });

    let a = &mut b.appearance;
    section(ui, t("Color & finish"));
    color_row(ui, t("Base color"), &mut a.base_color);
    ui.horizontal_wrapped(|ui| {
        for p in &PRESETS {
            if ui.small_button(t(p.name)).clicked() {
                a.metallic = p.metallic;
                a.roughness = p.roughness;
                a.reflectance = p.reflectance;
                a.clearcoat = p.clearcoat;
            }
        }
    });
    slider(ui, &mut a.metallic, 0.0..=1.0, t("metallic"));
    slider(ui, &mut a.roughness, 0.089..=1.0, t("roughness"));
    slider(ui, &mut a.reflectance, 0.0..=1.0, t("reflectance"));
    slider(ui, &mut a.clearcoat, 0.0..=1.0, t("clearcoat"));

    section(ui, t("Glow"));
    color_row(ui, t("Glow color"), &mut a.emissive);
    ui.add(
        egui::Slider::new(&mut a.emissive_strength, 0.0..=50.0)
            .logarithmic(true)
            .smallest_positive(0.1)
            .text(t("strength")),
    );

    if b.role != BoxRole::Owner {
        return;
    }
    ui.add_space(14.0);
    ui.separator();
    let id = b.id;
    if editor.confirm_delete == Some(id) {
        ui.label(tf(
            "Delete \u{201c}{}\u{201d} and everything inside it? You can put it back for {} days.",
            &[&b.name, &limits::TRASH_DAYS],
        ));
        ui.horizontal(|ui| {
            if ui.add(primary_button(t("Delete"))).clicked() {
                api.delete_box(id);
                editor.deleting = Some(id);
                editor.confirm_delete = None;
            }
            if ui.button(t("Keep it")).clicked() {
                editor.confirm_delete = None;
            }
        });
    } else if ui
        .add_enabled(
            editor.deleting != Some(id),
            egui::Button::new(
                egui::RichText::new(t("Delete this box\u{2026}")).color(palette::ERROR),
            ),
        )
        .clicked()
    {
        editor.confirm_delete = Some(id);
    }
}

/// Asks before a box shared with me is taken off my table.
fn leave_ui(ui: &mut egui::Ui, b: &MemoryBox, me: Uuid, editor: &mut EditorUi, api: &Api) {
    let id = b.id;
    ui.label(tf(
        "Take \u{201c}{}\u{201d} off your table? {} keeps it and could share it again.",
        &[&b.name, &b.owner.display_name],
    ));
    ui.horizontal(|ui| {
        if ui.add(primary_button(t("Remove"))).clicked() {
            api.leave_box(id, me);
            editor.deleting = Some(id);
            editor.confirm_delete = None;
        }
        if ui.button(t("Keep it")).clicked() {
            editor.confirm_delete = None;
        }
    });
}

// ---------------------------------------------------------------------------------------
// The empty table
// ---------------------------------------------------------------------------------------

/// With no boxes yet, a card on the empty table invites you to start one.
fn place_welcome_card(room: Res<Room>, mut panels: ResMut<Panels>) {
    if room.boxes.is_empty() && (!room.loading || room.failed.is_some()) {
        panels.show(
            PanelKind::Welcome,
            PanelPlacement {
                scale: 1.1,
                ..PanelPlacement::at(Vec3::new(0.0, 1.05, -0.5))
            },
        );
    } else {
        panels.hide(PanelKind::Welcome);
    }
}

fn welcome_card(
    mut contexts: Query<(&PanelContext, &mut EguiContext)>,
    mut panels: ResMut<Panels>,
    mut room: ResMut<Room>,
    mut replies: MessageReader<ApiReply>,
    api: Res<Api>,
    mut asked: Local<bool>,
) {
    if replies.read().any(|r| matches!(r, ApiReply::BoxCreated(_))) {
        *asked = false;
    }
    if !panels.is_shown(PanelKind::Welcome) {
        *asked = false;
        return;
    }
    let Some(ctx) = panel_ctx(&mut contexts, PanelKind::Welcome) else {
        return;
    };
    if let Some(why) = room.failed.as_ref().map(|f| f.why.clone()) {
        card(&ctx, &mut panels, PanelKind::Welcome, |ui| {
            title(ui, t("Your boxes are out of reach"));
            ui.add_space(8.0);
            ui.label(t(
                "They are safe, but the server can't be reached right now. Trying again\u{2026}"
            ));
            ui.label(muted(&why).small());
            ui.add_space(12.0);
            if ui.add(primary_button(t("Try again"))).clicked() {
                room.loading = true;
                api.load_boxes();
            }
        });
        return;
    }
    card(&ctx, &mut panels, PanelKind::Welcome, |ui| {
        title(ui, t("An Empty Table"));
        small_caps(ui, t("Every story needs a keeper"));
        ui.add_space(8.0);
        ui.label(t(
            "Begin a memory box: a little tin for notes and photos you want to keep. \
             You can share any box with friends, and it will sit on their table too."
        ));
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!*asked, primary_button(t("Begin a Memory Box")))
                .clicked()
            {
                *asked = true;
                api.create_box(&new_box_request(&room));
            }
            if *asked {
                ui.spinner();
            }
        });
    });
}
