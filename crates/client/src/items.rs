//! Box contents on the box card: adding notes and photos, and editing / deleting /
//! straightening the item picked up inside the box (the items themselves are 3D cards,
//! see `contents.rs`).

use std::collections::{HashMap, HashSet};

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_egui::{EguiContext, EguiTextureHandle, EguiUserTextures, egui};
use chrono::{DateTime, Utc};
use storykeep_shared::{
    BoxItem, CreateItemRequest, ImageUsage, ItemContent, ItemSurface, ItemTransform, MemoryBox,
    ServerEvent, TrashedItem, UpdateItemRequest, limits,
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
use crate::capsule::{self, When};
use crate::drafts::{self, Drafts, EditedItem};
use crate::lang::{t, tf};
use crate::map::{self, Picker};
use crate::panels::{PanelContext, PanelKind, PanelPass, Panels, card, panel_ctx, scroll_area};
use crate::state::{AppState, arrived, OpenBox, Room, Selection, Session, Toasts, Undo};
use crate::ui::{
    UiToggles, choice, field_label, kept_for, more_menu, muted, palette, primary_when, purge_button, short_date,
    title,
};

/// Most room a note's text takes on the item card (points): the card doesn't scroll,
/// the text does when it is longer.
const NOTE_TEXT_HEIGHT: f32 = 260.0;
/// Tallest a photo is shown on the item card (points).
const PHOTO_HEIGHT: f32 = 260.0;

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
            ItemContent::Place { name, .. } => (name.clone(), String::new(), String::new()),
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
    uploading: HashMap<Uuid, u32>,
    /// Photos put into boxes so far: each lands a little further round.
    dropped: usize,
    adding_note: bool,
    editing: Option<EditDraft>,
    confirm_delete: Option<Uuid>,
    /// The comment being written, and the item it is for.
    comment: (Option<Uuid>, String),
    commenting: bool,
    /// An edit is on its way.
    saving: bool,
    /// Items the server was asked to delete.
    deleting: HashSet<Uuid>,
    /// How much my photos take up.
    usage: Option<ImageUsage>,
    /// Asked whether to delete this for good.
    confirm_purge: Option<Uuid>,
    /// Sealing the new note as a letter, and until when.
    seal_note: bool,
    letter: When,
    /// What the form on the box card adds.
    form: Form,
    /// The place being marked.
    map: Option<Picker>,
    /// The box whose deleted items are listed, and those once loaded.
    trash: Option<(Uuid, Option<Vec<TrashedItem>>)>,
    /// The item in hand shows how it lies, to change that without dragging.
    arranging: bool,
}

/// What can be put into a box. One form at a time keeps the card small.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Form {
    #[default]
    Note,
    Photo,
    Place,
}

/// Everything the item UI needs, bundled so the card system stays small.
#[derive(SystemParam)]
pub struct ItemsUi<'w> {
    state: ResMut<'w, ItemsState>,
    cache: ResMut<'w, ImageCache>,
    textures: ResMut<'w, EguiUserTextures>,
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
        app.add_systems(Update, leave_trash.run_if(in_state(AppState::Room)));
        web::listen_for_dropped_files();
        app.init_resource::<ItemsState>()
            .add_systems(OnEnter(AppState::Room), take_up_draft)
            .add_systems(Update, note_draft.run_if(in_state(AppState::Room)))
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

/// Goes on with what this user was writing when the page was closed or the session ended.
fn take_up_draft(session: Res<Session>, mut state: ResMut<ItemsState>) {
    let Some(draft) = drafts::recall(&session) else {
        return;
    };
    state.new_title = draft.title;
    state.new_body = draft.body;
    state.editing = draft.edit.map(|e| EditDraft {
        item_id: e.item_id,
        title: e.title,
        body: e.body,
        caption: e.caption,
        base: e.base,
    });
}

fn note_draft(state: Res<ItemsState>, mut drafts: ResMut<Drafts>) {
    if !state.is_changed() {
        return;
    }
    drafts.now.title.clone_from(&state.new_title);
    drafts.now.body.clone_from(&state.new_body);
    drafts.now.edit = state.editing.as_ref().map(|e| EditedItem {
        item_id: e.item_id,
        title: e.title.clone(),
        body: e.body.clone(),
        caption: e.caption.clone(),
        base: e.base,
    });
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
    mut toggles: ResMut<UiToggles>,
    mut held: Local<Option<Uuid>>,
    mut slide: Local<f32>,
    mut panels: ResMut<Panels>,
) {
    // Whichever was opened last is seen: here an item picked up with the friends card open.
    if *held != focus.selected {
        *held = focus.selected;
        if held.is_some() && toggles.people_open {
            toggles.people_open = false;
        }
    }
    match in_hand(&focus, &selection, &room, &open).and_then(|b| Some((b, layout.position(b.id)?)))
    {
        Some(_) if toggles.cover_left() => panels.hide(PanelKind::Item),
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
fn new_item_transform(
    open: &OpenBox,
    shut: &ShutLid,
    box_id: Uuid,
    more: usize,
) -> ItemTransform {
    let items = open
        .detail_for(box_id)
        .map(|d| d.items.as_slice())
        .unwrap_or_default();
    let top = top_layer(open, box_id);
    let n = (items.len() + more) as f32;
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
                    // The live event may have brought it already.
                    let mut known = false;
                    if let Some(detail) =
                        open.detail.as_mut().filter(|d| d.memory_box.id == *box_id)
                    {
                        known = detail.items.iter().any(|i| i.id == item.id);
                        if !known {
                            detail.items.push(item.clone());
                        }
                    }
                    if !known && let Some(b) = room.get_mut(*box_id) {
                        b.item_count += 1;
                    }
                    focus.selected = Some(item.id);
                    match &item.content {
                        ItemContent::Note { .. } => {
                            state.adding_note = false;
                            state.new_title.clear();
                            state.new_body.clear();
                            state.seal_note = false;
                            toasts.info(if item.is_sealed() {
                                t("The letter is sealed")
                            } else {
                                t("Note tucked into the box")
                            });
                        }
                        ItemContent::Place { .. } => {
                            state.map = None;
                            toasts.info(t("Place marked"));
                        }
                        ItemContent::Image { .. } => {
                            state.image_caption.clear();
                            toasts.info(t("Photo added"));
                        }
                    }
                }
                Err(e) => {
                    state.adding_note = false;
                    if let Some(map) = &mut state.map {
                        map.adding = false;
                    }
                    toasts.error(tf("Could not add it: {}", &[e]));
                }
            },
            ApiReply::ItemMoved {
                box_id,
                item_id,
                result,
            } => {
                arrived(&mut open.moving, *item_id);
                if let Err(e) = result {
                    toasts.error(tf("Could not save the change: {}", &[e]));
                    // Back to where it really is, unless it is being moved again.
                    if open.id == Some(*box_id) && !open.moving.contains_key(item_id) {
                        api.load_box(*box_id);
                    }
                }
            }
            ApiReply::ItemUpdated { box_id, result }
            | ApiReply::ItemPlaced { box_id, result }
            | ApiReply::ItemCommented { box_id, result } => {
                let commented = matches!(reply, ApiReply::ItemCommented { .. });
                if commented {
                    state.commenting = false;
                }
                if matches!(reply, ApiReply::ItemUpdated { .. }) {
                    state.saving = false;
                }
                match result {
                    Ok(item) => {
                        if commented && state.comment.0 == Some(item.id) {
                            state.comment.1.clear();
                        }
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
                        toasts.error(tf("Could not save the change: {}", &[e]));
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
            } => { state.deleting.remove(item_id); match result {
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
                    toasts.deleted(
                        t("Taken out of the box"),
                        Undo::Item {
                            box_id: *box_id,
                            item_id: *item_id,
                        },
                    );
                    if state.trash.as_ref().is_some_and(|(b, _)| b == box_id) {
                        api.load_box_trash(*box_id);
                    }
                }
                Err(e) => toasts.error(tf("Could not delete it: {}", &[e])),
            } },
            ApiReply::ItemRestored { box_id, result } => match result {
                Ok(item) => {
                    let mut known = false;
                    if let Some(detail) =
                        open.detail.as_mut().filter(|d| d.memory_box.id == *box_id)
                    {
                        known = detail.items.iter().any(|i| i.id == item.id);
                        if !known {
                            detail.items.push(item.clone());
                            detail.items.sort_by_key(|i| (i.created_at, i.id));
                        }
                    }
                    if !known && let Some(b) = room.get_mut(*box_id) {
                        b.item_count += 1;
                    }
                    if let Some((b, Some(items))) = &mut state.trash
                        && b == box_id
                    {
                        items.retain(|t| t.item.id != item.id);
                    }
                    toasts.info(t("Back in the box"));
                }
                Err(e) => toasts.error(tf("Could not put it back: {}", &[e])),
            },
            ApiReply::BoxTrash { box_id, result } => {
                if state.trash.as_ref().is_some_and(|(b, _)| b == box_id) {
                    match result {
                        Ok(items) => state.trash = Some((*box_id, Some(items.clone()))),
                        Err(e) => {
                            state.trash = None;
                            toasts.error(tf("Could not load it: {}", &[e]));
                        }
                    }
                }
            }
            ApiReply::ImageUsage(Ok(usage)) => state.usage = Some(*usage),
            ApiReply::Purged { box_id, result } => {
                match result {
                    Ok(()) => toasts.info(t("Deleted for good")),
                    Err(e) => toasts.error(tf("Could not delete it: {}", &[e])),
                }
                api.load_usage();
                if let Some(id) = box_id
                    && state.trash.as_ref().is_some_and(|(b, _)| b == id)
                {
                    api.load_box_trash(*id);
                }
            }
            ApiReply::PlacesFound(result) => {
                if let Some(map) = &mut state.map {
                    map.found(result);
                }
            }
            ApiReply::Located(result) => {
                if let Some(map) = &mut state.map {
                    map.located(result);
                }
            }
            ApiReply::UploadStarted { box_id } => *state.uploading.entry(*box_id).or_default() += 1,
            ApiReply::ImageUploaded {
                box_id,
                caption,
                result,
            } => {
                arrived(&mut state.uploading, *box_id);
                state.dropped += 1;
                api.load_usage();
                match result {
                    Ok(info) => api.create_item(
                        *box_id,
                        &CreateItemRequest::Image {
                            image_id: info.id,
                            caption: caption.clone(),
                            transform: Some(new_item_transform(
                                &open,
                                &shut,
                                *box_id,
                                state.dropped,
                            )),
                        },
                    ),
                    Err(e) => toasts.error(tf("Upload failed: {}", &[e])),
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
        toasts.error(t("Log in first, then drop pictures onto a box"));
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
            toasts.error(t("Drop pictures onto a box"));
            continue;
        };
        if room.get(box_id).is_some_and(|b| !b.role.can_add()) {
            toasts.error(t("You can only look at this box"));
            continue;
        }
        if room.get(box_id).is_some_and(|b| b.is_sealed()) {
            toasts.error(t("This time capsule is sealed"));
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
            ItemContent::Note { .. } if item.is_sealed() => t("Sealed letter"),
            ItemContent::Note { .. } => t("Note in hand"),
            ItemContent::Place { .. } => t("Place in hand"),
            ItemContent::Image { .. } => t("Photo in hand"),
        };
        ui.horizontal(|ui| {
            title(ui, kind);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                if ui
                    .add(egui::Button::new("\u{00d7}").frame(false))
                    .on_hover_text(t("Put it down"))
                    .clicked()
                {
                    p.focus.selected = None;
                }
                // Only looking: nothing to move or change.
                if b.role.can_add() {
                    more_menu(ui, |ui| item_menu(ui, b, &item, p));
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
                if let Some(seal) = item.seal.filter(|s| s.is_shut())
                    && capsule::shut_ui(ui, &seal, b.role.can_add(), "Break the seal")
                {
                    p.api.open_letter(b.id, item.id);
                }
                if !body.is_empty() {
                    // The card itself doesn't scroll: a long note's text does.
                    scroll_area(ui, ("note-body", item.id), NOTE_TEXT_HEIGHT, |ui| {
                        ui.label(body);
                    });
                }
            }
            ItemContent::Place { name, lat, lon } => {
                ui.label(egui::RichText::new(name).strong());
                if let Some(ready) = p.cache.ready(map::place_key(*lat, *lon)) {
                    let id = p
                        .textures
                        .add_image(EguiTextureHandle::Weak(ready.bevy.id()));
                    let width = ui.available_width();
                    ui.add(
                        egui::Image::new((id, egui::vec2(width, width * 0.75))).corner_radius(4),
                    );
                }
                if ui
                    .small_button(t("Open in Yandex Maps"))
                    .on_hover_text(format!("{lat:.5}, {lon:.5}"))
                    .clicked()
                {
                    web::open_elsewhere(&map::yandex_url(*lat, *lon));
                }
            }
            ItemContent::Image { image, caption } => {
                if let Some(ready) = p.cache.ready(image.id) {
                    let [w, h] = ready.size.map(|s| s.max(1) as f32);
                    let id = p
                        .textures
                        .add_image(EguiTextureHandle::Weak(ready.bevy.id()));
                    let width = ui.available_width().min(PHOTO_HEIGHT * w / h);
                    ui.add(
                        egui::Image::new((id, egui::vec2(width, width * h / w)))
                            .corner_radius(4),
                    );
                }
                if !caption.is_empty() {
                    ui.label(egui::RichText::new(caption).italics());
                }
            }
        }
        reactions_ui(ui, b, &item, p);
        if !b.role.can_add() {
            return;
        }
        if p.state.arranging {
            arrange_ui(ui, b, &item, open, p);
        }
        if p.state.confirm_delete == Some(item.id) {
            ui.horizontal(|ui| {
                if ui
                    .button(egui::RichText::new(t("Yes, delete")).color(palette::ERROR))
                    .clicked()
                {
                    p.api.delete_item(b.id, item.id);
                    p.state.deleting.insert(item.id);
                    p.state.confirm_delete = None;
                }
                if ui.button(t("No")).clicked() {
                    p.state.confirm_delete = None;
                }
            });
        }
    });
}

/// What can be done with the item in hand, behind its card's three dots.
fn item_menu(ui: &mut egui::Ui, b: &MemoryBox, item: &BoxItem, p: &mut ItemsUi) {
    let mine = can_edit(b, item, &p.session);
    if mine && !item.is_sealed() && ui.button(t("Edit")).clicked() {
        p.state.editing = Some(EditDraft::of(item));
    }
    if ui
        .selectable_label(p.state.arranging, t("Arrange"))
        .clicked()
    {
        p.state.arranging = !p.state.arranging;
    }
    if mine
        && ui
            .add_enabled(
                !p.state.deleting.contains(&item.id),
                egui::Button::new(egui::RichText::new(t("Delete")).color(palette::ERROR)),
            )
            .clicked()
    {
        p.state.confirm_delete = Some(item.id);
    }
    ui.label(muted(t("Drag it to move it \u{00b7} the brass knob turns and resizes it")).small());
}

/// Which face the item lies on, its turn and its size. Faces that are hard to drag onto
/// (the lid's top faces away while the box is open) can be picked here.
fn arrange_ui(
    ui: &mut egui::Ui,
    b: &MemoryBox,
    item: &BoxItem,
    open: &OpenBox,
    p: &mut ItemsUi,
) {
    let now = item.transform.unwrap_or_default();
    let mut next = None;
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(t("Put it"));
        let mut surface = now.surface;
        egui::ComboBox::from_id_salt(("surface", item.id))
            .selected_text(t(surface.label()))
            .show_ui(ui, |ui| {
                for s in ItemSurface::ALL {
                    ui.selectable_value(&mut surface, s, t(s.label()));
                }
            });
        if surface != now.surface {
            next = Some(ItemTransform {
                surface,
                // In the middle of its new face, on top of what is there.
                x: 0.0,
                y: 0.0,
                layer: (top_layer(open, b.id) + 1).min(ItemTransform::MAX_LAYER),
                ..now
            });
        }
    });
    ui.horizontal(|ui| {
        if ui
            .small_button(t("Straighten"))
            .on_hover_text(t("Turn it square to the box"))
            .clicked()
        {
            next = Some(ItemTransform { rotation: 0.0, ..now });
        }
        if ui.small_button(t("Normal size")).clicked() {
            next = Some(ItemTransform { scale: 1.0, ..now });
        }
    });
    if let Some(transform) = next {
        p.place.write(PlaceItem {
            box_id: b.id,
            item_id: item.id,
            transform,
        });
    }
}

/// Most room the comments on an item take on its card before they scroll (points).
const COMMENTS_HEIGHT: f32 = 130.0;

/// Hearts and comments of the item in hand.
fn reactions_ui(ui: &mut egui::Ui, b: &MemoryBox, item: &BoxItem, p: &mut ItemsUi) {
    let me = p.session.my_id();
    let mine = item.hearts.iter().any(|u| Some(u.id) == me);
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let r = heart_button(ui, mine, item.hearts.len());
        if r.clicked() {
            p.api.heart_item(b.id, item.id, !mine);
        }
        if !item.hearts.is_empty() {
            let names: Vec<&str> = item.hearts.iter().map(|u| u.display_name.as_str()).collect();
            ui.add(egui::Label::new(muted(names.join(", ")).small()).truncate());
        }
    });
    if !item.comments.is_empty() {
        scroll_area(ui, ("comments", item.id), COMMENTS_HEIGHT, |ui| {
            for c in &item.comments {
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(&c.author.display_name).small().strong());
                    ui.label(egui::RichText::new(&c.body).small());
                    if (Some(c.author.id) == me || b.role.can_edit())
                        && ui
                            .add(egui::Button::new(muted("\u{00d7}").small()).frame(false))
                            .on_hover_text(t("Delete this comment"))
                            .clicked()
                    {
                        p.api.delete_comment(b.id, item.id, c.id);
                    }
                });
            }
        });
    }
    if !b.role.can_add() {
        return;
    }
    let s = &mut *p.state;
    if s.comment.0 != Some(item.id) {
        s.comment = (Some(item.id), String::new());
    }
    let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(
        row,
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            let ready = !s.commenting && !s.comment.1.trim().is_empty();
            let mut send = ui
                .add_enabled(ready, egui::Button::new(t("Send")))
                .clicked();
            let r = ui.add(
                egui::TextEdit::singleline(&mut s.comment.1)
                    .hint_text(t("Write a comment"))
                    .margin(egui::Margin::symmetric(8, 6))
                    .char_limit(limits::COMMENT_MAX)
                    .desired_width(ui.available_width()),
            );
            send |= ready && r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if send {
                s.commenting = true;
                p.api
                    .comment_item(b.id, item.id, s.comment.1.trim().to_owned());
            }
        },
    );
}

/// A heart (drawn, without the very tip of its notch: none of the fonts has one) and how many there are; filled if mine is
/// among them.
fn heart_button(ui: &mut egui::Ui, mine: bool, count: usize) -> egui::Response {
    let text = if count == 0 {
        String::new()
    } else {
        count.to_string()
    };
    let galley = ui.painter().layout_no_wrap(
        text,
        egui::FontId::proportional(13.0),
        palette::INK,
    );
    let size = egui::vec2(24.0 + galley.size().x, 22.0);
    let (rect, r) = ui.allocate_exact_size(size, egui::Sense::click());
    let center = egui::pos2(rect.left() + 10.0, rect.center().y);
    let k = if r.hovered() { 0.56 } else { 0.5 };
    let outline: Vec<egui::Pos2> = (1..40)
        .map(|i| {
            let a = i as f32 / 40.0 * std::f32::consts::TAU;
            let x = 16.0 * a.sin().powi(3);
            let y = 13.0 * a.cos() - 5.0 * (2.0 * a).cos() - 2.0 * (3.0 * a).cos() - (4.0 * a).cos();
            center + egui::vec2(x, -y) * k
        })
        .collect();
    if mine {
        // Not convex: two halves are close enough to it.
        for side in [-1.0, 1.0] {
            let half: Vec<egui::Pos2> = outline
                .iter()
                .copied()
                .filter(|p| (p.x - center.x) * side >= -0.01)
                .collect();
            ui.painter().add(egui::Shape::convex_polygon(
                half,
                palette::ACCENT,
                egui::Stroke::NONE,
            ));
        }
    }
    ui.painter().add(egui::Shape::closed_line(
        outline,
        egui::Stroke::new(1.4, palette::ACCENT),
    ));
    ui.painter().galley(
        egui::pos2(rect.left() + 22.0, rect.center().y - galley.size().y * 0.5),
        galley,
        palette::INK,
    );
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(if mine {
            t("Take your heart back")
        } else {
            t("Give it a heart")
        })
}

/// Shows what was taken out of the box lately, instead of the forms.
pub fn open_trash(b: &MemoryBox, p: &mut ItemsUi) {
    p.state.trash = Some((b.id, None));
    p.api.load_box_trash(b.id);
}

/// Back to the forms.
pub fn close_trash(p: &mut ItemsUi) {
    p.state.trash = None;
}

/// Another box, or none: its list of deleted items isn't wanted any more.
fn leave_trash(selection: Res<Selection>, mut state: ResMut<ItemsState>) {
    if state
        .trash
        .as_ref()
        .is_some_and(|(id, _)| selection.selected != Some(*id))
    {
        state.trash = None;
    }
}

/// What was taken out of the box lately, to put back.
fn trash_ui(ui: &mut egui::Ui, b: &MemoryBox, p: &mut ItemsUi) {
    let mut back = false;
    ui.horizontal(|ui| {
        field_label(ui, t("Recently deleted"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            back = ui.small_button(t("Back")).clicked();
        });
    });
    if back {
        p.state.trash = None;
        return;
    }
    let ItemsState {
        trash,
        confirm_purge,
        ..
    } = &mut *p.state;
    let Some((id, items)) = trash else {
        return;
    };
    if *id != b.id {
        return;
    }
    let Some(items) = items else {
        ui.spinner();
        return;
    };
    if items.is_empty() {
        ui.label(muted(t("Nothing was deleted here")).small());
        return;
    }
    scroll_area(ui, ("trash", b.id), COMMENTS_HEIGHT, |ui| {
        for gone in items {
            let name = match &gone.item.content {
                ItemContent::Note { title, body } if title.is_empty() => body.trim(),
                ItemContent::Note { title, .. } => title,
                ItemContent::Place { name, .. } => name,
                ItemContent::Image { caption, .. } if caption.is_empty() => t("Photo"),
                ItemContent::Image { caption, .. } => caption,
            };
            let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(
                row,
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    if purge_button(ui, confirm_purge, gone.item.id) {
                        p.api.purge_item(b.id, gone.item.id);
                    }
                    if ui.small_button(t("Put back")).clicked() {
                        p.api.restore_item(b.id, gone.item.id);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(name.lines().next().unwrap_or_default()).truncate())
                            .on_hover_text(tf("Deleted on {}", &[&short_date(&gone.deleted_at)]));
                    });
                },
            );
        }
    });
    ui.label(muted(kept_for()).small());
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
                    .hint_text(t("Title"))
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
        ItemContent::Place { .. } => {
            ui.add(
                egui::TextEdit::singleline(&mut draft.title)
                    .hint_text(t("Name of the place"))
                    .char_limit(limits::NOTE_TITLE_MAX)
                    .desired_width(f32::INFINITY),
            );
            if !draft.title.trim().is_empty() {
                save = Some(UpdateItemRequest {
                    title: Some(draft.title.trim().to_owned()),
                    ..default()
                });
            }
        }
        ItemContent::Image { .. } => {
            ui.add(
                egui::TextEdit::singleline(&mut draft.caption)
                    .hint_text(t("Caption"))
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
            t("Somebody else changed this while you were writing. It now says:"),
        );
        let theirs = match &item.content {
            ItemContent::Note { title, body } => format!("{title}\n{body}"),
            ItemContent::Image { caption, .. } => caption.clone(),
            ItemContent::Place { name, .. } => name.clone(),
        };
        scroll_area(ui, ("note-theirs", item.id), 100.0, |ui| {
            ui.label(egui::RichText::new(theirs.trim()).italics());
        });
    }
    ui.horizontal(|ui| {
        let label = if conflict {
            t("Save mine instead")
        } else {
            t("Save")
        };
        if primary_when(ui, save.is_some() && !p.state.saving, label).clicked()
            && let Some(mut req) = save
        {
            // Having seen their version, mine may replace that one (but no later one).
            if conflict {
                base = item.updated_at;
            }
            req.base_updated_at = Some(base);
            p.api.update_item(b.id, item.id, &req);
            p.state.saving = true;
        }
        let cancel = if conflict {
            t("Keep theirs")
        } else {
            t("Cancel")
        };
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
            ui.label(muted(t("Opening the box\u{2026}")));
        });
        return;
    }
    if let Some(err) = &open.error {
        ui.colored_label(palette::ERROR, err);
        if ui.button(t("Try again")).clicked() {
            p.api.load_box(b.id);
        }
        return;
    }
    // Keep the image cache warm for photos in the box (the 3D cards show them).
    if let Some(detail) = open.detail_for(b.id) {
        for item in &detail.items {
            if let ItemContent::Image { image, .. } = &item.content {
                ImageCache::load(&mut p.cache, image);
            }
        }
    }
    let empty = open.detail_for(b.id).is_some_and(|d| d.items.is_empty());
    if !b.role.can_add() {
        ui.label(muted(if empty {
            t("This box is still empty.")
        } else {
            t("You can look at everything in this box. Click a note or a photo to pick it up.")
        }));
        return;
    }
    if empty {
        ui.label(muted(t(
            "This box is still empty. Tuck a note or a photo inside!"
        )));
        ui.add_space(4.0);
    }

    if p.state.trash.as_ref().is_some_and(|(id, _)| *id == b.id) {
        trash_ui(ui, b, p);
        return;
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 18.0;
        for (form, name) in [
            (Form::Note, "Note"),
            (Form::Photo, "Photo"),
            (Form::Place, "Place"),
        ] {
            if choice(ui, p.state.form == form, t(name)) {
                p.state.form = form;
            }
        }
    });
    ui.add_space(4.0);
    match p.state.form {
        Form::Note => note_form(ui, b, open, p),
        Form::Photo => photo_form(ui, b, p),
        Form::Place => place_form(ui, b, open, p),
    }
}

fn place_form(ui: &mut egui::Ui, b: &MemoryBox, open: &OpenBox, p: &mut ItemsUi) {
    let map = p.state.map.get_or_insert_with(Picker::default);
    if let Some((name, lat, lon)) = map.ui(ui, &mut p.cache, &mut p.textures, &p.api) {
        p.api.create_item(
            b.id,
            &CreateItemRequest::Place {
                name,
                lat,
                lon,
                transform: Some(new_item_transform(open, &p.shut, b.id, 0)),
            },
        );
    }
}

fn note_form(ui: &mut egui::Ui, b: &MemoryBox, open: &OpenBox, p: &mut ItemsUi) {
    let s = &mut *p.state;
    ui.add(
        egui::TextEdit::singleline(&mut s.new_title)
            .hint_text(t("Title (optional)"))
            .char_limit(limits::NOTE_TITLE_MAX)
            .margin(egui::Margin::symmetric(8, 6))
            .desired_width(f32::INFINITY),
    );
    ui.add(
        egui::TextEdit::multiline(&mut s.new_body)
            .hint_text(t("What memories are you keeping safe?"))
            .char_limit(limits::NOTE_BODY_MAX)
            .desired_rows(3)
            .margin(egui::Margin::symmetric(8, 6))
            .desired_width(f32::INFINITY),
    );
    ui.checkbox(&mut s.seal_note, t("Seal it as a letter"));
    let opens_at = s.seal_note.then(|| s.letter.ui(ui));
    let ready = (!s.new_body.trim().is_empty() || !s.new_title.trim().is_empty())
        && !s.adding_note
        && opens_at != Some(None);
    ui.horizontal(|ui| {
        if primary_when(ui, ready, t("Tuck It In")).clicked() {
            s.adding_note = true;
            p.api.create_item(
                b.id,
                &CreateItemRequest::Note {
                    title: s.new_title.trim().to_owned(),
                    body: s.new_body.clone(),
                    transform: Some(new_item_transform(open, &p.shut, b.id, 0)),
                    opens_at: opens_at.flatten(),
                },
            );
        }
        if s.adding_note {
            ui.spinner();
        }
    });
}

fn photo_form(ui: &mut egui::Ui, b: &MemoryBox, p: &mut ItemsUi) {
    ui.add(
        egui::TextEdit::singleline(&mut p.state.image_caption)
            .hint_text(t("Caption (optional)"))
            .char_limit(limits::CAPTION_MAX)
            .margin(egui::Margin::symmetric(8, 6))
            .desired_width(f32::INFINITY),
    );
    ui.horizontal(|ui| {
        let uploading = p.state.uploading.get(&b.id).copied().unwrap_or(0);
        if ui
            .add_enabled(uploading == 0, egui::Button::new(t("Upload Photo\u{2026}")))
            .on_hover_text(t("PNG, JPEG, WebP or GIF. Large photos are made smaller."))
            .clicked()
            && let Err(e) = p
                .api
                .pick_and_upload_image(b.id, p.state.image_caption.trim().to_owned())
        {
            p.toasts
                .error(tf("Could not open the file picker: {}", &[&e]));
        }
        if uploading > 0 {
            ui.spinner();
            ui.label(muted(tf("uploading {}\u{2026}", &[&uploading])));
        }
    });
    if let Some(u) = p.state.usage {
        let mb = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
        let text = tf(
            "Your photos: {} of {} MB",
            &[
                &format!("{:.1}", mb(u.used)),
                &format!("{:.0}", mb(u.limit)),
            ],
        );
        // Nearly full: said louder.
        let text = if u.used * 10 > u.limit * 9 {
            egui::RichText::new(text).color(palette::ERROR)
        } else {
            muted(text)
        };
        ui.label(text.small());
    }
}
