//! Box contents on the box card: adding notes and photos, and editing / deleting /
//! straightening the item picked up inside the box (the items themselves are 3D cards,
//! see `contents.rs`).

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_egui::{EguiContext, egui};
use chrono::{DateTime, Utc};
use storykeep_shared::{
    BoxItem, CreateItemRequest, ItemContent, ItemSurface, ItemTransform, MemoryBox,
    ServerEvent, limits,
};
use uuid::Uuid;

use crate::api::{self, Api, ApiReply};
use crate::boxes::BoxBody;
use crate::camera::OrbitCamera;
use crate::web;
use bevy::picking::mesh_picking::ray_cast::{MeshRayCast, MeshRayCastSettings, RayCastVisibility};
use crate::boxes::BoxLayout;
use crate::contents::{Grab, ItemFocus, PlaceItem, ShutLid};
use crate::camera::apply_camera;
use crate::editor::CardsBeside;
use crate::images::ImageCache;
use crate::panels::{PanelContext, PanelKind, PanelPass, Panels, card, panel_ctx, scroll_area};
use crate::state::{AppState, OpenBox, Room, Selection, Session, Toasts};
use crate::ui::{field_label, muted, palette, primary_button, short_date, title};

/// Most room a note's text takes on the item card (points): the card doesn't scroll,
/// the text does when it is longer.
const NOTE_TEXT_HEIGHT: f32 = 260.0;

struct EditDraft {
    item_id: Uuid,
    title: String,
    body: String,
    caption: String,
    /// `updated_at` of the item this edit started from: if it isn't the item's any more,
    /// somebody else changed it meanwhile.
    base: DateTime<Utc>,
}

impl EditDraft {
    fn of(item: &BoxItem) -> Self {
        let (title, body, caption) = match &item.content {
            ItemContent::Note { title, body } => (title.clone(), body.clone(), String::new()),
            ItemContent::Image { caption, .. } => (String::new(), String::new(), caption.clone()),
        };
        Self {
            item_id: item.id,
            title,
            body,
            caption,
            base: item.updated_at,
        }
    }
}

#[derive(Resource, Default)]
pub struct ItemsState {
    new_title: String,
    new_body: String,
    image_caption: String,
    /// Box an image is currently being uploaded into.
    uploading: Option<Uuid>,
    adding_note: bool,
    editing: Option<EditDraft>,
    confirm_delete: Option<Uuid>,
}

/// Everything the item UI needs, bundled so the card system stays small.
#[derive(SystemParam)]
pub struct ItemsUi<'w> {
    state: ResMut<'w, ItemsState>,
    cache: ResMut<'w, ImageCache>,
    api: Res<'w, Api>,
    session: Res<'w, Session>,
    toasts: ResMut<'w, Toasts>,
    focus: ResMut<'w, ItemFocus>,
    shut: Res<'w, ShutLid>,
    place: MessageWriter<'w, PlaceItem>,
}

pub struct ItemsPlugin;

impl Plugin for ItemsPlugin {
    fn build(&self, app: &mut App) {
        web::listen_for_dropped_files();
        app.init_resource::<ItemsState>()
            .add_systems(OnEnter(AppState::Login), |mut s: ResMut<ItemsState>| {
                *s = ItemsState::default();
            })
            .add_systems(
                Update,
                (
                    handle_item_replies,
                    apply_live_items,
                    place_item_card.after(apply_camera),
                )
                    .run_if(in_state(AppState::Room)),
            )
            .add_systems(OnExit(AppState::Room), |mut p: ResMut<Panels>| {
                p.hide(PanelKind::Item);
            })
            .add_systems(Update, drop_photos.before(handle_item_replies))
            .add_systems(PanelPass(PanelKind::Item), item_card);
    }
}

/// Items added, changed, moved or taken out by somebody else (see `live`): into the
/// open box's contents, or, for a shut box, its lid-top items and count.
fn apply_live_items(
    mut replies: MessageReader<ApiReply>,
    mut open: ResMut<OpenBox>,
    mut room: ResMut<Room>,
    mut state: ResMut<ItemsState>,
    mut focus: ResMut<ItemFocus>,
    grab: Res<Grab>,
) {
    for reply in replies.read() {
        let ApiReply::Live(event) = reply else {
            continue;
        };
        match event {
            ServerEvent::ItemCreated { item } | ServerEvent::ItemUpdated { item } => {
                let created = matches!(event, ServerEvent::ItemCreated { .. });
                let mut known = false;
                if let Some(detail) = open.detail.as_mut().filter(|d| d.memory_box.id == item.box_id)
                {
                    match detail.items.iter_mut().find(|i| i.id == item.id) {
                        Some(slot) => {
                            known = true;
                            // The item in hand goes where the pointer takes it.
                            let transform = if grab.held() == Some(item.id) {
                                slot.transform
                            } else {
                                item.transform
                            };
                            *slot = item.clone();
                            slot.transform = transform;
                        }
                        None => detail.items.push(item.clone()),
                    }
                }
                if let Some(b) = room.get_mut(item.box_id) {
                    if created && !known {
                        b.item_count += 1;
                    }
                    // A shut box shows only what lies on its lid (the open one keeps
                    // this in step itself, `contents::sync_lid_items`).
                    b.on_lid.retain(|i| i.id != item.id);
                    if item
                        .transform
                        .is_some_and(|t| t.surface == ItemSurface::LidTop)
                    {
                        b.on_lid.push(item.clone());
                        b.on_lid.sort_by_key(|i| (i.created_at, i.id));
                    }
                }
            }
            ServerEvent::ItemDeleted { box_id, item_id } => {
                if let Some(detail) = open.detail.as_mut().filter(|d| d.memory_box.id == *box_id) {
                    detail.items.retain(|i| i.id != *item_id);
                }
                if let Some(b) = room.get_mut(*box_id) {
                    b.item_count = (b.item_count - 1).max(0);
                    b.on_lid.retain(|i| i.id != *item_id);
                }
                if focus.selected == Some(*item_id) {
                    focus.selected = None;
                }
                if state.editing.as_ref().is_some_and(|e| e.item_id == *item_id) {
                    state.editing = None;
                }
            }
            _ => {}
        }
    }
}

/// The box holding the item in hand, if an item is picked up.
fn in_hand<'a>(
    focus: &ItemFocus,
    selection: &Selection,
    room: &'a Room,
    open: &OpenBox,
) -> Option<&'a MemoryBox> {
    let id = selection.selected?;
    let item = focus.selected?;
    open.detail_for(id)?.items.iter().find(|i| i.id == item)?;
    room.get(id)
}

/// The card of the item in hand floats to the left of the open box, out of its way (its own card is on
/// the right).
fn place_item_card(
    focus: Res<ItemFocus>,
    selection: Res<Selection>,
    room: Res<Room>,
    open: Res<OpenBox>,
    layout: Res<BoxLayout>,
    beside: CardsBeside,
    mut slide: Local<f32>,
    mut panels: ResMut<Panels>,
) {
    match in_hand(&focus, &selection, &room, &open).and_then(|b| Some((b, layout.position(b.id)?)))
    {
        Some((b, at)) => {
            let placement = beside.place(b, at, PanelKind::Item, -1.0, &panels, &mut slide);
            panels.show(PanelKind::Item, placement);
        }
        None => {
            *slide = 0.0;
            panels.hide(PanelKind::Item);
        }
    }
}

fn item_card(
    mut contexts: Query<(&PanelContext, &mut EguiContext)>,
    mut panels: ResMut<Panels>,
    selection: Res<Selection>,
    room: Res<Room>,
    open: Res<OpenBox>,
    mut items_ui: ItemsUi,
) {
    if !panels.is_shown(PanelKind::Item) {
        return;
    }
    let Some(b) = in_hand(&items_ui.focus, &selection, &room, &open).cloned() else {
        return;
    };
    let Some(ctx) = panel_ctx(&mut contexts, PanelKind::Item) else {
        return;
    };
    card(&ctx, &mut panels, PanelKind::Item, |ui| {
        selected_item_ui(ui, &b, &open, &mut items_ui);
    });
}

/// The highest stacking layer in a box.
fn top_layer(open: &OpenBox, box_id: Uuid) -> u32 {
    open.detail_for(box_id)
        .into_iter()
        .flat_map(|d| d.items.iter())
        .filter_map(|i| i.transform.map(|t| t.layer))
        .max()
        .unwrap_or(0)
}

/// Where a new item lands: near the middle, a little scattered, on top of the rest; on
/// the lid while it is shut (see [`ShutLid`]), else inside.
fn new_item_transform(open: &OpenBox, shut: &ShutLid, box_id: Uuid) -> ItemTransform {
    let items = open
        .detail_for(box_id)
        .map(|d| d.items.as_slice())
        .unwrap_or_default();
    let top = top_layer(open, box_id);
    let n = items.len() as f32;
    // Golden-angle scatter so consecutive items don't land on top of each other.
    let a = n * 2.399_963;
    let r = 0.12 + 0.03 * (n % 5.0);
    ItemTransform {
        x: (a.cos() * r).clamp(-0.4, 0.4),
        y: (a.sin() * r).clamp(-0.4, 0.4),
        rotation: (a * 0.7).sin() * 0.2,
        scale: 1.0,
        layer: (top + 1).min(ItemTransform::MAX_LAYER),
        surface: if shut.0 == Some(box_id) {
            ItemSurface::LidTop
        } else {
            ItemSurface::Floor
        },
    }
}

fn handle_item_replies(
    mut replies: MessageReader<ApiReply>,
    mut open: ResMut<OpenBox>,
    mut room: ResMut<Room>,
    mut state: ResMut<ItemsState>,
    mut toasts: ResMut<Toasts>,
    mut focus: ResMut<ItemFocus>,
    api: Res<Api>,
    shut: Res<ShutLid>,
) {
    for reply in replies.read() {
        match reply {
            ApiReply::ItemCreated { box_id, result } => match result {
                Ok(item) => {
                    if let Some(detail) =
                        open.detail.as_mut().filter(|d| d.memory_box.id == *box_id)
                    {
                        detail.items.push(item.clone());
                    }
                    if let Some(b) = room.get_mut(*box_id) {
                        b.item_count += 1;
                    }
                    focus.selected = Some(item.id);
                    match &item.content {
                        ItemContent::Note { .. } => {
                            state.adding_note = false;
                            state.new_title.clear();
                            state.new_body.clear();
                            toasts.info("Note tucked into the box");
                        }
                        ItemContent::Image { .. } => {
                            state.image_caption.clear();
                            toasts.info("Photo added");
                        }
                    }
                }
                Err(e) => {
                    state.adding_note = false;
                    toasts.error(format!("Could not add it: {e}"));
                }
            },
            ApiReply::ItemUpdated { box_id, result } | ApiReply::ItemPlaced { box_id, result } => {
                match result {
                    Ok(item) => {
                        if let Some(detail) =
                            open.detail.as_mut().filter(|d| d.memory_box.id == *box_id)
                            && let Some(slot) = detail.items.iter_mut().find(|i| i.id == item.id)
                        {
                            // The local position is always the newest (it may have
                            // been moved again while this request was in flight).
                            let transform = slot.transform;
                            *slot = item.clone();
                            slot.transform = transform;
                        }
                        // Moving it leaves an edit going on.
                        if matches!(reply, ApiReply::ItemUpdated { .. })
                            && state.editing.as_ref().is_some_and(|e| e.item_id == item.id)
                        {
                            state.editing = None;
                        }
                    }
                    Err(e) => {
                        toasts.error(format!("Could not save the change: {e}"));
                        // Not allowed any more, gone, or changed by somebody else: show
                        // what is really there (an edit going on stays open).
                        if matches!(e.status, 403 | 404 | 409) && open.id == Some(*box_id) {
                            api.load_box(*box_id);
                        }
                    }
                }
            }
            ApiReply::ItemDeleted {
                box_id,
                item_id,
                result,
            } => match result {
                Ok(()) => {
                    if let Some(detail) =
                        open.detail.as_mut().filter(|d| d.memory_box.id == *box_id)
                    {
                        detail.items.retain(|i| i.id != *item_id);
                    }
                    if let Some(b) = room.get_mut(*box_id) {
                        b.item_count = (b.item_count - 1).max(0);
                    }
                    if focus.selected == Some(*item_id) {
                        focus.selected = None;
                    }
                }
                Err(e) => toasts.error(format!("Could not delete it: {e}")),
            },
            ApiReply::UploadStarted { box_id } => state.uploading = Some(*box_id),
            ApiReply::ImageUploaded {
                box_id,
                caption,
                result,
            } => {
                state.uploading = None;
                match result {
                    Ok(info) => api.create_item(
                        *box_id,
                        &CreateItemRequest::Image {
                            image_id: info.id,
                            caption: caption.clone(),
                            transform: Some(new_item_transform(&open, &shut, *box_id)),
                        },
                    ),
                    Err(e) => toasts.error(format!("Upload failed: {e}")),
                }
            }
            _ => {}
        }
    }
}


/// Pictures dropped from the desktop go into the box they land on, else into the open
/// box; that box opens (a drop on a shut lid puts them on top, see `new_item_transform`).
fn drop_photos(
    state: Res<State<AppState>>,
    api: Res<Api>,
    room: Res<Room>,
    mut selection: ResMut<Selection>,
    mut toasts: ResMut<Toasts>,
    mut ray_cast: MeshRayCast,
    cameras: Query<(&Camera, &GlobalTransform), With<OrbitCamera>>,
    parents: Query<&ChildOf>,
    bodies: Query<&BoxBody>,
) {
    let drops = web::take_dropped_files();
    if drops.is_empty() {
        return;
    }
    if *state.get() != AppState::Room {
        toasts.error("Log in first, then drop pictures onto a box");
        return;
    }
    // The box a mesh belongs to.
    let box_of = |e: Entity| {
        std::iter::once(e)
            .chain(parents.iter_ancestors(e))
            .find_map(|a| bodies.get(a).ok())
            .map(|b| b.id)
    };
    for drop in drops {
        let under = cameras.single().ok().and_then(|(camera, tf)| {
            let ray = camera
                .viewport_to_world(tf, Vec2::from(drop.position))
                .ok()?;
            let settings = MeshRayCastSettings {
                visibility: RayCastVisibility::Visible,
                filter: &|e| box_of(e).is_some(),
                early_exit_test: &|_| true,
            };
            let (hit, _) = ray_cast.cast_ray(ray, &settings).first()?;
            box_of(*hit)
        });
        let Some(box_id) = under
            .or(selection.selected)
            .filter(|id| room.get(*id).is_some())
        else {
            toasts.error("Drop pictures onto a box");
            continue;
        };
        if room.get(box_id).is_some_and(|b| !b.role.can_add()) {
            toasts.error("You can only look at this box");
            continue;
        }
        selection.selected = Some(box_id);
        for file in drop.files {
            api.upload_image(box_id, file, String::new());
        }
    }
}

fn can_edit(b: &MemoryBox, item: &BoxItem, session: &Session) -> bool {
    b.role
        .can_edit_item(session.my_id() == Some(item.author.id))
}

/// The item picked up in the box: who added it, editing, deleting, straightening.
pub fn selected_item_ui(ui: &mut egui::Ui, b: &MemoryBox, open: &OpenBox, p: &mut ItemsUi) {
    let Some(item) = p
        .focus
        .selected
        .and_then(|id| open.detail_for(b.id)?.items.iter().find(|i| i.id == id))
        .cloned()
    else {
        return;
    };
    ui.vertical(|ui| {
        ui.set_width(ui.available_width());
        let kind = match &item.content {
            ItemContent::Note { .. } => "Note",
            ItemContent::Image { .. } => "Photo",
        };
        ui.horizontal(|ui| {
            title(ui, &format!("{kind} in hand"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                if ui
                    .add(egui::Button::new("\u{00d7}").frame(false))
                    .on_hover_text("Put it down")
                    .clicked()
                {
                    p.focus.selected = None;
                }
            });
        });
        ui.label(
            muted(format!(
                "{} \u{00b7} {}",
                item.author.display_name,
                short_date(&item.created_at)
            ))
            .small(),
        );
        let editing = p
            .state
            .editing
            .as_ref()
            .is_some_and(|e| e.item_id == item.id);
        if editing && can_edit(b, &item, &p.session) {
            edit_item_ui(ui, b, &item, p);
            return;
        }
        match &item.content {
            ItemContent::Note { title, body } => {
                if !title.is_empty() {
                    ui.label(egui::RichText::new(title).strong());
                }
                if !body.is_empty() {
                    // The card itself doesn't scroll: a long note's text does.
                    scroll_area(ui, ("note-body", item.id), NOTE_TEXT_HEIGHT, |ui| {
                        ui.label(body);
                    });
                }
            }
            ItemContent::Image { caption, .. } => {
                if !caption.is_empty() {
                    ui.label(egui::RichText::new(caption).italics());
                }
            }
        }
        // Only looking: nothing to move or change.
        if !b.role.can_add() {
            return;
        }
        ui.add_space(4.0);
        // Faces that are hard to drag onto (the lid's top faces away while the box
        // is open) can be picked here too.
        let t = item.transform.unwrap_or_default();
        ui.horizontal(|ui| {
            ui.label(muted("Put it").small());
            let mut surface = t.surface;
            egui::ComboBox::from_id_salt(("surface", item.id))
                .selected_text(surface.label())
                .show_ui(ui, |ui| {
                    for s in ItemSurface::ALL {
                        ui.selectable_value(&mut surface, s, s.label());
                    }
                });
            if surface != t.surface {
                p.place.write(PlaceItem {
                    box_id: b.id,
                    item_id: item.id,
                    // In the middle of its new face, on top of what is there.
                    transform: ItemTransform {
                        surface,
                        x: 0.0,
                        y: 0.0,
                        layer: (top_layer(open, b.id) + 1).min(ItemTransform::MAX_LAYER),
                        ..t
                    },
                });
            }
        });
        ui.horizontal_wrapped(|ui| {
            if ui
                .small_button("Straighten")
                .on_hover_text("Turn it square to the box")
                .clicked()
            {
                p.place.write(PlaceItem {
                    box_id: b.id,
                    item_id: item.id,
                    transform: ItemTransform { rotation: 0.0, ..t },
                });
            }
            if ui.small_button("Normal size").clicked() {
                p.place.write(PlaceItem {
                    box_id: b.id,
                    item_id: item.id,
                    transform: ItemTransform { scale: 1.0, ..t },
                });
            }
            if !can_edit(b, &item, &p.session) {
                return;
            }
            if ui.small_button("Edit").clicked() {
                p.state.editing = Some(EditDraft::of(&item));
            }
            if p.state.confirm_delete == Some(item.id) {
                if ui
                    .small_button(egui::RichText::new("Yes, delete").color(palette::ERROR))
                    .clicked()
                {
                    p.api.delete_item(b.id, item.id);
                    p.state.confirm_delete = None;
                }
                if ui.small_button("No").clicked() {
                    p.state.confirm_delete = None;
                }
            } else if ui.small_button("Delete").clicked() {
                p.state.confirm_delete = Some(item.id);
            }
        });
        ui.label(
            muted(
                "Drag it to move it, onto a wall too \u{00b7} drag it up past the open lid \
                 to put it on top (the lid shuts), off the lid's front to put it back \
                 inside \u{00b7} drag the brass knob to turn and resize",
            )
            .small(),
        );
    });
}

fn edit_item_ui(ui: &mut egui::Ui, b: &MemoryBox, item: &BoxItem, p: &mut ItemsUi) {
    let Some(draft) = p.state.editing.as_mut() else {
        return;
    };
    let mut save = None;
    match &item.content {
        ItemContent::Note { .. } => {
            ui.add(
                egui::TextEdit::singleline(&mut draft.title)
                    .hint_text("Title")
                    .char_limit(limits::NOTE_TITLE_MAX)
                    .desired_width(f32::INFINITY),
            );
            scroll_area(ui, ("note-edit", item.id), NOTE_TEXT_HEIGHT, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut draft.body)
                        .char_limit(limits::NOTE_BODY_MAX)
                        .desired_rows(4)
                        .desired_width(f32::INFINITY),
                );
            });
            if !draft.body.trim().is_empty() || !draft.title.trim().is_empty() {
                save = Some(api::note_update(
                    draft.title.trim().to_owned(),
                    draft.body.clone(),
                ));
            }
        }
        ItemContent::Image { .. } => {
            ui.add(
                egui::TextEdit::singleline(&mut draft.caption)
                    .hint_text("Caption")
                    .char_limit(limits::CAPTION_MAX)
                    .desired_width(f32::INFINITY),
            );
            save = Some(api::caption_update(draft.caption.trim().to_owned()));
        }
    }
    let mut base = draft.base;
    let conflict = base != item.updated_at;
    if conflict {
        ui.colored_label(
            palette::ERROR,
            "Somebody else changed this while you were writing. It now says:",
        );
        let theirs = match &item.content {
            ItemContent::Note { title, body } => format!("{title}\n{body}"),
            ItemContent::Image { caption, .. } => caption.clone(),
        };
        scroll_area(ui, ("note-theirs", item.id), 100.0, |ui| {
            ui.label(egui::RichText::new(theirs.trim()).italics());
        });
    }
    ui.horizontal(|ui| {
        let label = if conflict { "Save mine instead" } else { "Save" };
        if ui
            .add_enabled(save.is_some(), primary_button(label))
            .clicked()
            && let Some(mut req) = save
        {
            // Having seen their version, mine may replace that one (but no later one).
            if conflict {
                base = item.updated_at;
            }
            req.base_updated_at = Some(base);
            p.api.update_item(b.id, item.id, &req);
        }
        let cancel = if conflict { "Keep theirs" } else { "Cancel" };
        if ui.button(cancel).clicked() {
            p.state.editing = None;
        }
    });
}

/// The "Add" tab: a note or a photo (for whoever may only look: just that).
pub fn add_ui(ui: &mut egui::Ui, b: &MemoryBox, open: &OpenBox, p: &mut ItemsUi) {
    if open.id != Some(b.id) || open.loading {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(muted("Opening the box\u{2026}"));
        });
        return;
    }
    if let Some(err) = &open.error {
        ui.colored_label(palette::ERROR, err);
        if ui.button("Try again").clicked() {
            p.api.load_box(b.id);
        }
        return;
    }
    // Keep the image cache warm for photos in the box (the 3D cards show them).
    if let Some(detail) = open.detail_for(b.id) {
        for item in &detail.items {
            if let ItemContent::Image { image, .. } = &item.content {
                ImageCache::load(&mut p.cache, image, &p.api);
            }
        }
    }
    let empty = open.detail_for(b.id).is_some_and(|d| d.items.is_empty());
    if !b.role.can_add() {
        ui.label(muted(if empty {
            "This box is still empty."
        } else {
            "You can look at everything in this box. Click a note or a photo to pick it up."
        }));
        return;
    }
    if empty {
        ui.label(muted(
            "This box is still empty. Tuck a note or a photo inside!",
        ));
        ui.add_space(4.0);
    }

    field_label(ui, "Write a note");
    let s = &mut *p.state;
    ui.add(
        egui::TextEdit::singleline(&mut s.new_title)
            .hint_text("Title (optional)")
            .char_limit(limits::NOTE_TITLE_MAX)
            .margin(egui::Margin::symmetric(8, 6))
            .desired_width(f32::INFINITY),
    );
    ui.add(
        egui::TextEdit::multiline(&mut s.new_body)
            .hint_text("What memories are you keeping safe?")
            .char_limit(limits::NOTE_BODY_MAX)
            .desired_rows(3)
            .margin(egui::Margin::symmetric(8, 6))
            .desired_width(f32::INFINITY),
    );
    let ready = (!s.new_body.trim().is_empty() || !s.new_title.trim().is_empty()) && !s.adding_note;
    ui.horizontal(|ui| {
        if ui
            .add_enabled(ready, primary_button("Tuck It In"))
            .clicked()
        {
            s.adding_note = true;
            p.api.create_item(
                b.id,
                &CreateItemRequest::Note {
                    title: s.new_title.trim().to_owned(),
                    body: s.new_body.clone(),
                    transform: Some(new_item_transform(open, &p.shut, b.id)),
                },
            );
        }
        if s.adding_note {
            ui.spinner();
        }
    });

    ui.add_space(10.0);
    field_label(ui, "Add a photo");
    ui.add(
        egui::TextEdit::singleline(&mut p.state.image_caption)
            .hint_text("Caption (optional)")
            .char_limit(limits::CAPTION_MAX)
            .margin(egui::Margin::symmetric(8, 6))
            .desired_width(f32::INFINITY),
    );
    ui.horizontal(|ui| {
        let uploading = p.state.uploading == Some(b.id);
        if ui
            .add_enabled(!uploading, egui::Button::new("Upload Photo\u{2026}"))
            .on_hover_text("PNG, JPEG, WebP or GIF, up to 10 MiB")
            .clicked()
            && let Err(e) = p
                .api
                .pick_and_upload_image(b.id, p.state.image_caption.trim().to_owned())
        {
            p.toasts
                .error(format!("Could not open the file picker: {e}"));
        }
        if uploading {
            ui.spinner();
            ui.label(muted("uploading\u{2026}"));
        }
    });
}
