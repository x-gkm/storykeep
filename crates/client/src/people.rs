//! Connections ("fellow keepers"): my find name, connecting by find name, incoming /
//! outgoing requests and friends on a floating card, and the per-box sharing tab. A box
//! shared with a friend shows up on their tabletop: it is the same box for both.

use std::collections::HashSet;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_egui::{EguiContext, egui};
use storykeep_shared::{
    BoxDetail, BoxRole, BoxShare, Connection, ConnectionStatus, MemoryBox, ServerEvent, limits,
};
use uuid::Uuid;

use crate::api::{Api, ApiReply};
use crate::camera::{OrbitCamera, apply_camera};
use crate::lang::{t, tf};
use crate::panels::{
    PanelContext, PanelKind, PanelPass, PanelPlacement, Panels, card, panel_ctx, scroll_area,
};
use crate::state::{AppState, OpenBox, Room, Session, Toasts};
use crate::typing;
use crate::ui::{UiToggles, muted, palette, small_caps, title};

#[derive(Resource, Default)]
pub struct People {
    connections: Vec<Connection>,
    loaded: bool,
    find_input: String,
    connecting: bool,
    error: Option<String>,
    confirm_remove: Option<Uuid>,
    /// (box, user) share toggles waiting for the server.
    pending_shares: HashSet<(Uuid, Uuid)>,
}

impl People {
    fn accepted(&self) -> impl Iterator<Item = &Connection> {
        self.connections
            .iter()
            .filter(|c| c.status == ConnectionStatus::Accepted)
    }

    fn upsert(&mut self, c: &Connection) {
        match self.connections.iter_mut().find(|x| x.id == c.id) {
            Some(slot) => *slot = c.clone(),
            None => self.connections.push(c.clone()),
        }
    }
}

pub struct PeoplePlugin;

impl Plugin for PeoplePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<People>()
            .add_systems(OnEnter(AppState::Login), |mut p: ResMut<People>| {
                *p = People::default();
            })
            .add_systems(OnEnter(AppState::Room), |api: Res<Api>| {
                api.load_connections()
            })
            .add_systems(
                Update,
                handle_people_replies.run_if(in_state(AppState::Room)),
            )
            .add_systems(
                Update,
                // After the camera moved, or the card trails it by a frame.
                place_people_card
                    .after(apply_camera)
                    .run_if(in_state(AppState::Room)),
            )
            .add_systems(OnExit(AppState::Room), |mut p: ResMut<Panels>| {
                p.hide(PanelKind::People)
            })
            .add_systems(PanelPass(PanelKind::People), people_card);
    }
}

/// Toasts what others did between two lists of my connections: asked to connect, or
/// accepted my request.
fn announce_changes(before: &[Connection], after: &[Connection], toasts: &mut Toasts) {
    for c in after {
        let was = before.iter().find(|b| b.id == c.id);
        match (c.status, c.outgoing, was.map(|b| b.status)) {
            (ConnectionStatus::Pending, false, None) => {
                toasts.info(tf("{} wants to connect", &[&c.user.display_name]))
            }
            (ConnectionStatus::Accepted, true, Some(ConnectionStatus::Pending)) => {
                toasts.info(tf("{} accepted your request", &[&c.user.display_name]))
            }
            _ => {}
        }
    }
}

fn handle_people_replies(
    mut replies: MessageReader<ApiReply>,
    mut people: ResMut<People>,
    mut open: ResMut<OpenBox>,
    mut toasts: ResMut<Toasts>,
    mut room: ResMut<Room>,
    api: Res<Api>,
) {
    for reply in replies.read() {
        match reply {
            ApiReply::Connections(result) => match result {
                Ok(list) => {
                    if people.loaded {
                        announce_changes(&people.connections, list, &mut toasts);
                    }
                    people.connections = list.clone();
                    people.loaded = true;
                }
                Err(e) => warn!("could not load connections: {e}"),
            },
            // Somebody asked, accepted or went (or I did, in another tab).
            ApiReply::Live(ServerEvent::Connections) | ApiReply::LiveReconnected => {
                api.load_connections()
            }
            ApiReply::ConnectionRequested(result) => {
                people.connecting = false;
                match result {
                    Ok(c) => {
                        people.upsert(c);
                        people.find_input.clear();
                        people.error = None;
                        if c.status == ConnectionStatus::Accepted {
                            toasts
                                .info(tf("You're now connected with {}", &[&c.user.display_name]));
                        } else {
                            toasts.info(tf("Request sent to {}", &[&c.user.display_name]));
                        }
                    }
                    Err(e) => people.error = Some(e.message.clone()),
                }
            }
            ApiReply::ConnectionAccepted(result) => match result {
                Ok(c) => {
                    people.upsert(c);
                    toasts.info(tf("You're now connected with {}", &[&c.user.display_name]));
                }
                Err(e) => toasts.error(tf("Could not accept: {}", &[e])),
            },
            ApiReply::ConnectionRemoved { id, result } => match result {
                Ok(()) => {
                    people.connections.retain(|c| c.id != *id);
                    // Shares between us were removed server-side; refresh what I can see.
                    room.loading = true;
                    api.load_boxes();
                    if let Some(id) = open.id {
                        api.load_box(id);
                    }
                }
                Err(e) => toasts.error(tf("Could not remove: {}", &[e])),
            },
            ApiReply::ShareChanged {
                box_id,
                user,
                role,
                result,
            } => {
                people.pending_shares.remove(&(*box_id, user.id));
                match result {
                    Ok(()) => {
                        if let Some(detail) =
                            open.detail.as_mut().filter(|d| d.memory_box.id == *box_id)
                        {
                            let shares = &mut detail.shared_with;
                            let known = shares.iter_mut().find(|s| s.user.id == user.id);
                            match (role, known) {
                                (Some(role), Some(share)) => share.role = *role,
                                (Some(role), None) => shares.push(BoxShare {
                                    user: user.clone(),
                                    role: *role,
                                }),
                                (None, _) => shares.retain(|s| s.user.id != user.id),
                            }
                        }
                    }
                    Err(e) => toasts.error(tf("Could not change sharing: {}", &[e])),
                }
            }
            _ => {}
        }
    }
}

/// The friends card floats just in front of the camera, at the left below the logo, so
/// it stays put and readable wherever you look on the table.
fn place_people_card(
    toggles: Res<UiToggles>,
    camera: Single<&Transform, With<OrbitCamera>>,
    window: Single<&Window, With<bevy::window::PrimaryWindow>>,
    mut panels: ResMut<Panels>,
) {
    if !toggles.people_open {
        panels.hide(PanelKind::People);
        return;
    }
    // Extents of the view at `DEPTH` in front of the camera (45° vertical field of view).
    const DEPTH: f32 = 2.4;
    let height = 2.0 * DEPTH * (std::f32::consts::FRAC_PI_8).tan();
    let width = height * window.width() / window.height().max(1.0);
    let scale = 0.8;
    let card_w = PanelPlacement::world_width(PanelKind::People, scale);
    let x = -width * 0.5 + width * 0.02 + card_w * 0.5;
    let y = height * 0.5 - height * 0.17;
    let position =
        camera.translation + camera.forward() * DEPTH + camera.right() * x + camera.up() * y;
    panels.show(
        PanelKind::People,
        PanelPlacement {
            position,
            scale,
            turn: 0.12,
        },
    );
}

fn people_card(
    mut contexts: Query<(&PanelContext, &mut EguiContext)>,
    mut panels: ResMut<Panels>,
    mut toggles: ResMut<UiToggles>,
    session: Res<Session>,
    mut people: ResMut<People>,
    api: Res<Api>,
) {
    if !panels.is_shown(PanelKind::People) {
        return;
    }
    let Some(ctx) = panel_ctx(&mut contexts, PanelKind::People) else {
        return;
    };
    card(&ctx, &mut panels, PanelKind::People, |ui| {
        ui.horizontal(|ui| {
            title(ui, t("Fellow Keepers"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                if ui.add(egui::Button::new("\u{00d7}").frame(false)).clicked() {
                    toggles.people_open = false;
                }
            });
        });
        small_caps(ui, t("Share boxes with friends"));
        ui.add_space(6.0);
        people_ui(ui, &session, &mut people, &api);
    });
}

/// How tall the lists of people (requests, friends) grow before they scroll, in points.
/// `PanelKind::People` has room for it, and the whole card still fits on screen
/// (`place_people_card`).
pub const LISTS_MAX_HEIGHT: f32 = 420.0;

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(egui::RichText::new(text).strong().color(palette::ACCENT));
}

fn people_ui(ui: &mut egui::Ui, session: &Session, people: &mut People, api: &Api) {
    if let Some(me) = &session.me {
        ui.horizontal_wrapped(|ui| {
            ui.label(muted(t("Your find name:")));
            ui.label(egui::RichText::new(&me.find_name).strong().monospace());
            if ui.small_button(t("Copy")).clicked() {
                ui.ctx().copy_text(me.find_name.clone());
            }
        });
        ui.label(muted(t("Share it with friends so they can connect with you.")).small());
    }

    heading(ui, t("Connect"));
    let mut submit = false;
    // Right-to-left so the field takes exactly the width the button leaves. (Sizing it
    // from a guess made the row overflow, and the resizable panel grew every frame.)
    let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(
        row,
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            let ok = people.find_input.trim().chars().count() >= limits::FIND_NAME_MIN
                && !people.connecting;
            if ui
                .add_enabled(ok, egui::Button::new(t("Connect")))
                .clicked()
            {
                submit = true;
            }
            let (_, enter) = typing::singleline(
                ui,
                &mut people.find_input,
                t("their find name"),
                limits::FIND_NAME_MAX,
                |edit| {
                    edit.hint_text(t("their find name"))
                        .desired_width(f32::INFINITY)
                },
            );
            submit |= ok && enter;
        },
    );
    if submit {
        people.connecting = true;
        people.error = None;
        api.connect(people.find_input.trim().to_owned());
    }
    if people.connecting {
        ui.spinner();
    }
    if let Some(err) = &people.error {
        ui.colored_label(palette::ERROR, err);
    }

    // The card grows with the lists of people; only past this height do they scroll.
    scroll_area(ui, "people-lists", LISTS_MAX_HEIGHT, |ui| {
        lists_ui(ui, people, api)
    });
}

/// Requests to me, friends, and my requests still waiting.
fn lists_ui(ui: &mut egui::Ui, people: &mut People, api: &Api) {
    let incoming: Vec<Connection> = people
        .connections
        .iter()
        .filter(|c| c.status == ConnectionStatus::Pending && !c.outgoing)
        .cloned()
        .collect();
    if !incoming.is_empty() {
        heading(ui, t("Wants to connect"));
        for c in incoming {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&c.user.display_name).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button(t("Decline")).clicked() {
                        api.remove_connection(c.id);
                    }
                    if ui.small_button(t("Accept")).clicked() {
                        api.accept_connection(c.id);
                    }
                });
            });
        }
    }

    heading(ui, t("Friends"));
    let friends: Vec<Connection> = people.accepted().cloned().collect();
    if friends.is_empty() {
        let text = if people.loaded {
            t("No connections yet.")
        } else {
            t("Loading\u{2026}")
        };
        ui.label(muted(text));
    }
    for c in friends {
        ui.horizontal(|ui| {
            ui.label(&c.user.display_name);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if people.confirm_remove == Some(c.id) {
                    if ui.small_button(t("Keep")).clicked() {
                        people.confirm_remove = None;
                    }
                    if ui
                        .small_button(egui::RichText::new(t("Remove")).color(palette::ERROR))
                        .clicked()
                    {
                        api.remove_connection(c.id);
                        people.confirm_remove = None;
                    }
                } else {
                    if ui
                        .small_button("\u{00d7}")
                        .on_hover_text(t("Remove connection"))
                        .clicked()
                    {
                        people.confirm_remove = Some(c.id);
                    }
                }
            });
        });
    }

    let outgoing: Vec<Connection> = people
        .connections
        .iter()
        .filter(|c| c.status == ConnectionStatus::Pending && c.outgoing)
        .cloned()
        .collect();
    if !outgoing.is_empty() {
        heading(ui, t("Waiting for them"));
        for c in outgoing {
            ui.horizontal(|ui| {
                ui.label(&c.user.display_name);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button(t("Cancel")).clicked() {
                        api.remove_connection(c.id);
                    }
                });
            });
        }
    }
}

/// What a role allows, to go after "you" or "they".
pub fn may(role: BoxRole) -> &'static str {
    match role {
        BoxRole::Owner => t("can do everything"),
        BoxRole::Editor => t("can edit everything"),
        BoxRole::Contributor => t("can add notes and photos"),
        BoxRole::Viewer => t("can look inside"),
    }
}

/// Everything the sharing tab needs.
#[derive(SystemParam)]
pub struct SharingUi<'w> {
    people: ResMut<'w, People>,
    api: Res<'w, Api>,
}

/// The "Sharing" tab of the box panel (owner only).
pub fn sharing_ui(ui: &mut egui::Ui, b: &MemoryBox, detail: Option<&BoxDetail>, p: &mut SharingUi) {
    let Some(detail) = detail else {
        ui.spinner();
        return;
    };
    ui.label(muted(t(
        "Friends you share this box with get the very same box on their table. \
         You choose what each of them may do.",
    )));
    ui.add_space(6.0);
    let friends: Vec<Connection> = p.people.accepted().cloned().collect();
    if friends.is_empty() {
        ui.label(muted(t(
            "Connect with someone first (Menu \u{2192} Friends) to share this box.",
        )));
        return;
    }
    let (now, most) = (detail.shared_with.len(), limits::BOX_PEOPLE_MAX);
    ui.label(muted(tf("Shared with {} of at most {} people", &[&now, &most])).small());
    for c in friends {
        let share = detail.shared_with.iter().find(|s| s.user.id == c.user.id);
        let key = (b.id, c.user.id);
        let busy = p.people.pending_shares.contains(&key);
        ui.horizontal(|ui| {
            let mut checked = share.is_some();
            if ui
                .add_enabled(
                    !busy && (share.is_some() || now < most),
                    egui::Checkbox::new(&mut checked, &c.user.display_name),
                )
                .changed()
            {
                p.people.pending_shares.insert(key);
                p.api.set_share(
                    b.id,
                    c.user.clone(),
                    checked.then_some(BoxRole::Contributor),
                );
            }
            if busy {
                ui.spinner();
            }
            let Some(share) = share else {
                return;
            };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut role = share.role;
                ui.add_enabled_ui(!busy, |ui| {
                    egui::ComboBox::from_id_salt(("share-role", c.user.id))
                        .selected_text(t(role.label()))
                        .width(92.0)
                        .show_ui(ui, |ui| {
                            for r in BoxRole::SHARED {
                                ui.selectable_value(&mut role, r, t(r.label()));
                            }
                        });
                });
                if role != share.role {
                    p.people.pending_shares.insert(key);
                    p.api.set_share(b.id, c.user.clone(), Some(role));
                }
            });
        });
    }
    if !detail.shared_with.is_empty() {
        ui.add_space(6.0);
        for (role, what) in [
            (BoxRole::Viewer, t("see what is inside, change nothing")),
            (
                BoxRole::Contributor,
                t("add things, change their own, move anything"),
            ),
            (
                BoxRole::Editor,
                t("also change or delete anything inside, and the box's name and look"),
            ),
        ] {
            ui.label(muted(format!("{}: {what}", t(role.label()))).small());
        }
    }
    // Shares with people who are no longer connections (shouldn't normally happen).
    for s in &detail.shared_with {
        if !p.people.accepted().any(|c| c.user.id == s.user.id) {
            ui.label(muted(tf("also shared with {}", &[&s.user.display_name])));
        }
    }
}
