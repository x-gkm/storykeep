//! App-wide state: the top-level [`AppState`], session, the boxes on the tabletop,
//! selection, the opened box and toasts. Also handles the replies that change the set
//! of boxes.

use bevy::prelude::*;
use storykeep_shared::{BoxDetail, BoxRole, Me, MemoryBox, ServerEvent};
use uuid::Uuid;

use crate::api::{Api, ApiReply};
use crate::editor::PendingSaves;
use crate::lang::{t, tf};
use crate::web;

#[derive(States, Default, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppState {
    /// Waiting for `GET /api/me`.
    #[default]
    Boot,
    Login,
    Room,
}

#[derive(Resource, Default)]
pub struct Session {
    pub me: Option<Me>,
}

impl Session {
    pub fn my_id(&self) -> Option<Uuid> {
        self.me.as_ref().map(|m| m.id)
    }
}

#[derive(Resource, Default)]
pub struct Room {
    /// Every box on my tabletop: mine first, then the ones shared with me (a shared box
    /// is the very same box for everybody it is shared with).
    pub boxes: Vec<MemoryBox>,
    pub loading: bool,
    /// The box I put on the table (see [`Room::on_table`]).
    chosen: Option<Uuid>,
}

/// Where the box on the table is remembered in this browser.
const CHOSEN_KEY: &str = "storykeep-box";

impl Room {
    /// The one box standing on the table: the one chosen last, else the first. The others
    /// wait in the menu.
    pub fn on_table(&self) -> Option<&MemoryBox> {
        self.chosen
            .and_then(|id| self.get(id))
            .or(self.boxes.first())
    }

    /// Whether box `id` is the one on the table.
    pub fn is_on_table(&self, id: Uuid) -> bool {
        self.on_table().is_some_and(|b| b.id == id)
    }

    /// Puts another box on the table.
    pub fn put_on_table(&mut self, id: Uuid) {
        self.chosen = Some(id);
        web::remember(CHOSEN_KEY, &id.to_string());
    }

    /// The box `step` places after (or before) the one on the table, going round.
    pub fn neighbour(&self, step: isize) -> Option<Uuid> {
        let n = self.boxes.len() as isize;
        let at = self.position_on_table()? as isize;
        Some(self.boxes[(at + step).rem_euclid(n) as usize].id)
    }

    pub fn position_on_table(&self) -> Option<usize> {
        let id = self.on_table()?.id;
        self.boxes.iter().position(|b| b.id == id)
    }

    pub fn get(&self, id: Uuid) -> Option<&MemoryBox> {
        self.boxes.iter().find(|b| b.id == id)
    }

    pub fn get_mut(&mut self, id: Uuid) -> Option<&mut MemoryBox> {
        self.boxes.iter_mut().find(|b| b.id == id)
    }
}

#[derive(Resource, Default)]
pub struct Selection {
    pub selected: Option<Uuid>,
    pub hovered: Option<Uuid>,
}

/// Contents of the selected box, loaded via `GET /api/boxes/{id}`.
#[derive(Resource, Default)]
pub struct OpenBox {
    pub id: Option<Uuid>,
    pub detail: Option<BoxDetail>,
    pub loading: bool,
    pub error: Option<String>,
}

impl OpenBox {
    pub fn detail_for(&self, id: Uuid) -> Option<&BoxDetail> {
        self.detail.as_ref().filter(|d| d.memory_box.id == id)
    }
}

pub struct Toast {
    pub text: String,
    pub error: bool,
    pub age: f32,
    /// Offers to take it back.
    pub undo: Option<Undo>,
}

/// Putting back what was just deleted.
#[derive(Clone, Copy)]
pub enum Undo {
    Box(Uuid),
    Item { box_id: Uuid, item_id: Uuid },
}

#[derive(Resource, Default)]
pub struct Toasts {
    pub list: Vec<Toast>,
}

impl Toasts {
    pub fn info(&mut self, text: impl Into<String>) {
        self.push(text.into(), false, None);
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.push(text.into(), true, None);
    }

    /// Something was deleted, and can be put back.
    pub fn deleted(&mut self, text: impl Into<String>, undo: Undo) {
        self.push(text.into(), false, Some(undo));
    }

    fn push(&mut self, text: String, error: bool, undo: Option<Undo>) {
        // Collapse repeats (e.g. the same network error from several requests).
        self.list
            .retain(|t| t.text != text || (undo.is_some() && t.undo.is_some()));
        self.list.push(Toast {
            text,
            error,
            age: 0.0,
            undo,
        });
        if self.list.len() > 5 {
            self.list.remove(0);
        }
    }
}

pub struct StatePlugin;

impl Plugin for StatePlugin {
    fn build(&self, app: &mut App) {
        app.init_state::<AppState>()
            .init_resource::<Session>()
            .init_resource::<Room>()
            .init_resource::<Selection>()
            .init_resource::<OpenBox>()
            .init_resource::<Toasts>()
            .add_systems(OnEnter(AppState::Login), reset_user_data)
            .add_systems(OnEnter(AppState::Room), enter_room)
            .add_systems(Update, handle_session_expired)
            .add_systems(
                Update,
                (handle_room_replies, load_selected_box, handle_box_detail)
                    .chain()
                    .run_if(in_state(AppState::Room)),
            );
    }
}

fn reset_user_data(
    mut session: ResMut<Session>,
    mut room: ResMut<Room>,
    mut selection: ResMut<Selection>,
    mut open: ResMut<OpenBox>,
) {
    session.me = None;
    *room = Room::default();
    *selection = Selection::default();
    *open = OpenBox::default();
}

fn enter_room(mut room: ResMut<Room>, api: Res<Api>) {
    room.loading = true;
    room.chosen = web::recall(CHOSEN_KEY).and_then(|id| id.parse().ok());
    api.load_boxes();
    api.load_usage();
}

fn handle_session_expired(
    mut replies: MessageReader<ApiReply>,
    state: Res<State<AppState>>,
    mut next: ResMut<NextState<AppState>>,
    mut toasts: ResMut<Toasts>,
) {
    let expired = replies
        .read()
        .any(|r| matches!(r, ApiReply::SessionExpired));
    if expired && *state.get() == AppState::Room {
        toasts.error(t("Your session has ended. Please log in again."));
        next.set(AppState::Login);
    }
}

fn handle_room_replies(
    mut replies: MessageReader<ApiReply>,
    mut room: ResMut<Room>,
    mut selection: ResMut<Selection>,
    mut toasts: ResMut<Toasts>,
    open: Res<OpenBox>,
    saves: Res<PendingSaves>,
    api: Res<Api>,
) {
    for reply in replies.read() {
        match reply {
            ApiReply::Boxes(result) => {
                let first = std::mem::take(&mut room.loading) && room.boxes.is_empty();
                match result {
                    Ok(boxes) => {
                        // Mine first (oldest first), then shared ones.
                        let mut boxes = boxes.clone();
                        boxes.sort_by_key(|b| (b.role != BoxRole::Owner, b.created_at));
                        for b in &mut boxes {
                            let Some(old) = room.get(b.id) else {
                                if !first && b.role != BoxRole::Owner {
                                    toasts.info(tf(
                                        "{} shared \u{201c}{}\u{201d} with you: you {}",
                                        &[
                                            &b.owner.display_name,
                                            &b.name,
                                            &crate::people::may(b.role),
                                        ],
                                    ));
                                }
                                continue;
                            };
                            if old.role != b.role {
                                toasts.info(tf(
                                    "In \u{201c}{}\u{201d} you now {}",
                                    &[&b.name, &crate::people::may(b.role)],
                                ));
                            }
                            // An edit not saved yet is newer than the server's copy.
                            if b.role.can_edit() && saves.is_saving(b.id) {
                                b.name.clone_from(&old.name);
                                b.style = old.style;
                                b.appearance.clone_from(&old.appearance);
                            }
                        }
                        room.boxes = boxes;
                        if selection.selected.is_some_and(|id| room.get(id).is_none()) {
                            selection.selected = None;
                        }
                    }
                    Err(e) => toasts.error(tf("Could not load your boxes: {}", &[e])),
                }
            }
            ApiReply::BoxCreated(result) => match result {
                Ok(b) => {
                    // After my other boxes, before the shared ones.
                    let at = room
                        .boxes
                        .iter()
                        .position(|x| x.role != BoxRole::Owner)
                        .unwrap_or(room.boxes.len());
                    room.boxes.insert(at, b.clone());
                    room.put_on_table(b.id);
                    selection.selected = Some(b.id);
                    toasts.info(tf("Created \u{201c}{}\u{201d}", &[&b.name]));
                }
                Err(e) => toasts.error(tf("Could not create the box: {}", &[e])),
            },
            ApiReply::BoxDeleted { id, result } => match result {
                Ok(()) => {
                    room.boxes.retain(|b| b.id != *id);
                    if selection.selected == Some(*id) {
                        selection.selected = None;
                    }
                    toasts.deleted(t("Box deleted"), Undo::Box(*id));
                }
                Err(e) => toasts.error(tf("Could not delete the box: {}", &[e])),
            },
            ApiReply::BoxRestored(result) => match result {
                Ok(b) => {
                    toasts.info(tf("\u{201c}{}\u{201d} is back on your table", &[&b.name]));
                    room.put_on_table(b.id);
                    api.load_boxes();
                }
                Err(e) => toasts.error(tf("Could not put it back: {}", &[e])),
            },
            ApiReply::BoxSealed { id, result } => match result {
                Ok(new) => {
                    if let Some(b) = room.get_mut(*id) {
                        b.seal = new.seal;
                    }
                    toasts.info(if new.is_sealed() {
                        t("The capsule is sealed")
                    } else {
                        t("The capsule is open")
                    });
                    if open.id == Some(*id) {
                        api.load_box(*id);
                    }
                }
                Err(e) => toasts.error(e.message.clone()),
            },
            ApiReply::BoxLeft { id, result } => match result {
                Ok(()) => {
                    room.boxes.retain(|b| b.id != *id);
                    if selection.selected == Some(*id) {
                        selection.selected = None;
                    }
                    toasts.info(t("Box taken off your table"));
                }
                Err(e) => toasts.error(tf("Could not remove the box: {}", &[e])),
            },
            ApiReply::BoxPlaced { id, result: Err(e) } => {
                let name = room.get(*id).map_or("?", |b| b.name.as_str());
                toasts.error(tf(
                    "Could not remember where \u{201c}{}\u{201d} stands: {}",
                    &[&name, e],
                ));
            }
            // Boxes came or went (or were moved, in another tab of mine).
            ApiReply::Live(ServerEvent::Boxes) => api.load_boxes(),
            // Sealed or opened by somebody: other contents to show.
            ApiReply::Live(ServerEvent::BoxUpdated { memory_box: new }) => {
                if let Some(b) = room.get_mut(new.id)
                    && b.seal != new.seal
                {
                    b.seal = new.seal;
                    if open.id == Some(new.id) {
                        api.load_box(new.id);
                    }
                }
            }
            // Who it is shared with changed (in another tab of mine).
            ApiReply::Live(ServerEvent::BoxShares { box_id }) => {
                if open.id == Some(*box_id) {
                    api.load_box(*box_id);
                }
            }
            // Missed events: everything again.
            ApiReply::LiveReconnected => {
                api.load_boxes();
                if let Some(id) = open.id {
                    api.load_box(id);
                }
            }
            _ => {}
        }
    }
}

/// Fetches the contents whenever the selection changes.
fn load_selected_box(selection: Res<Selection>, mut open: ResMut<OpenBox>, api: Res<Api>) {
    if !selection.is_changed() || open.id == selection.selected {
        return;
    }
    *open = OpenBox {
        id: selection.selected,
        loading: selection.selected.is_some(),
        ..default()
    };
    if let Some(id) = selection.selected {
        api.load_box(id);
    }
}

fn handle_box_detail(
    mut replies: MessageReader<ApiReply>,
    mut open: ResMut<OpenBox>,
    mut room: ResMut<Room>,
) {
    for reply in replies.read() {
        if let ApiReply::BoxDetail { id, result } = reply
            && open.id == Some(*id)
        {
            open.loading = false;
            match result {
                Ok(detail) => {
                    if let Some(b) = room.get_mut(*id) {
                        b.item_count = detail.memory_box.item_count;
                    }
                    open.detail = Some(detail.clone());
                    open.error = None;
                }
                Err(e) => open.error = Some(e.message.clone()),
            }
        }
    }
}
