//! Session check on startup, the floating login / register card, logout.

use bevy::prelude::*;
use bevy_egui::{EguiContext, egui};
use storykeep_shared::{LoginRequest, RegisterRequest, limits};

use crate::api::{Api, ApiReply};
use crate::lang::{t, tf};
use crate::panels::{PanelContext, PanelKind, PanelPass, PanelPlacement, Panels, card, panel_ctx};
use crate::scene::LOGIN_CARD;
use crate::state::{AppState, Session, Toasts};
use crate::ui::{field_label, muted, palette, language_link, primary_button, small_caps, title};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Tab {
    #[default]
    Login,
    Register,
}

#[derive(Resource, Default)]
struct AuthForm {
    tab: Tab,
    username: String,
    password: String,
    display_name: String,
    find_name: String,
    busy: bool,
    error: Option<String>,
}

pub struct AuthPlugin;

impl Plugin for AuthPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<AuthForm>()
            .add_systems(OnEnter(AppState::Boot), |api: Res<Api>| api.check_session())
            .add_systems(OnEnter(AppState::Login), clear_password)
            .add_systems(Update, handle_auth_replies)
            .add_systems(Update, place_auth_card.run_if(in_state(AppState::Login)))
            .add_systems(OnExit(AppState::Login), |mut p: ResMut<Panels>| {
                p.hide(PanelKind::Auth)
            })
            .add_systems(PanelPass(PanelKind::Auth), auth_card);
    }
}

fn clear_password(mut form: ResMut<AuthForm>) {
    form.password.clear();
    form.busy = false;
}

fn handle_auth_replies(
    mut replies: MessageReader<ApiReply>,
    mut session: ResMut<Session>,
    mut form: ResMut<AuthForm>,
    mut next: ResMut<NextState<AppState>>,
    mut toasts: ResMut<Toasts>,
) {
    for reply in replies.read() {
        match reply {
            ApiReply::Session(result) => match result {
                Ok(me) => {
                    session.me = Some(me.clone());
                    next.set(AppState::Room);
                }
                Err(e) => {
                    if !e.is_unauthorized() {
                        toasts.error(tf("Could not reach the server: {}", &[e]));
                    }
                    next.set(AppState::Login);
                }
            },
            ApiReply::Login(result) | ApiReply::Register(result) => {
                form.busy = false;
                match result {
                    Ok(me) => {
                        form.error = None;
                        form.password.clear();
                        toasts.info(tf("Welcome, {}!", &[&me.display_name]));
                        session.me = Some(me.clone());
                        next.set(AppState::Room);
                    }
                    Err(e) => form.error = Some(e.message.clone()),
                }
            }
            ApiReply::Logout(result) => {
                if let Err(e) = result {
                    // The session may already be gone; go to login either way.
                    warn!("logout failed: {e}");
                }
                next.set(AppState::Login);
            }
            _ => {}
        }
    }
}

/// Client-side checks mirroring the server's limits, so errors show before a round-trip.
fn validate(form: &AuthForm) -> Option<String> {
    let len = |s: &str| s.trim().chars().count();
    let user = len(&form.username);
    if !(limits::USERNAME_MIN..=limits::USERNAME_MAX).contains(&user) {
        return Some(tf(
            "Username must be {}\u{2013}{} characters",
            &[&limits::USERNAME_MIN, &limits::USERNAME_MAX],
        ));
    }
    let pw = form.password.chars().count();
    if form.tab == Tab::Register {
        if !(limits::PASSWORD_MIN..=limits::PASSWORD_MAX).contains(&pw) {
            return Some(tf(
                "Password must be at least {} characters",
                &[&limits::PASSWORD_MIN],
            ));
        }
        let display = len(&form.display_name);
        if display == 0 || display > limits::DISPLAY_NAME_MAX {
            return Some(t("Please choose a display name").into());
        }
        let find = len(&form.find_name);
        if !(limits::FIND_NAME_MIN..=limits::FIND_NAME_MAX).contains(&find) {
            return Some(tf(
                "Find name must be {}\u{2013}{} characters",
                &[&limits::FIND_NAME_MIN, &limits::FIND_NAME_MAX],
            ));
        }
    } else if pw == 0 {
        return Some(t("Please enter your password").into());
    }
    None
}

fn submit(form: &mut AuthForm, api: &Api) {
    if form.busy {
        return;
    }
    if let Some(err) = validate(form) {
        form.error = Some(err);
        return;
    }
    form.error = None;
    form.busy = true;
    match form.tab {
        Tab::Login => api.login(&LoginRequest {
            username: form.username.trim().to_owned(),
            password: form.password.clone(),
        }),
        Tab::Register => api.register(&RegisterRequest {
            username: form.username.trim().to_owned(),
            password: form.password.clone(),
            display_name: form.display_name.trim().to_owned(),
            find_name: form.find_name.trim().to_owned(),
        }),
    }
}

fn field(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut String,
    password: bool,
    hint: &str,
) -> egui::Response {
    field_label(ui, label);
    ui.add(
        egui::TextEdit::singleline(value)
            .password(password)
            .hint_text(hint)
            .margin(egui::Margin::symmetric(8, 6))
            .desired_width(f32::INFINITY),
    )
}

/// The welcome card floats over the open demo tin on the login screen.
fn place_auth_card(mut panels: ResMut<Panels>) {
    panels.show(
        PanelKind::Auth,
        PanelPlacement {
            scale: 0.95,
            ..PanelPlacement::at(LOGIN_CARD)
        },
    );
}

fn auth_card(
    mut contexts: Query<(&PanelContext, &mut EguiContext)>,
    mut panels: ResMut<Panels>,
    mut form: ResMut<AuthForm>,
    api: Res<Api>,
) {
    if !panels.is_shown(PanelKind::Auth) {
        return;
    }
    let Some(ctx) = panel_ctx(&mut contexts, PanelKind::Auth) else {
        return;
    };
    card(&ctx, &mut panels, PanelKind::Auth, |ui| {
        let f = &mut *form;
        let (heading, sub) = match f.tab {
            Tab::Login => (t("Welcome back, Keeper"), t("Open your memory boxes")),
            Tab::Register => (
                t("Welcome to Your Memory Box"),
                t("Become a keeper of stories"),
            ),
        };
        title(ui, heading);
        small_caps(ui, sub);
        ui.add_space(10.0);

        let mut enter = false;
        let r = field(ui, t("Username"), &mut f.username, false, t("your login name"));
        enter |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(2.0);
        let r = field(ui, t("Password"), &mut f.password, true, "");
        enter |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if f.tab == Tab::Register {
            ui.add_space(2.0);
            let r = field(
                ui,
                t("Display Name *"),
                &mut f.display_name,
                false,
                t("what friends see"),
            );
            enter |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.add_space(2.0);
            let r = field(
                ui,
                t("Find Name *"),
                &mut f.find_name,
                false,
                t("a name only friends would know"),
            );
            enter |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.label(muted(t("Friends connect with you by typing your find name exactly.")).small());
        }

        if let Some(err) = &f.error {
            ui.add_space(4.0);
            ui.colored_label(palette::ERROR, err);
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            let other = match f.tab {
                Tab::Login => t("Create an account"),
                Tab::Register => t("I have an account"),
            };
            if ui.button(other).clicked() {
                f.tab = match f.tab {
                    Tab::Login => Tab::Register,
                    Tab::Register => Tab::Login,
                };
                f.error = None;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = match f.tab {
                    Tab::Login => t("Open My Memory Boxes"),
                    Tab::Register => t("Save & Continue to My Boxes"),
                };
                if ui.add_enabled(!f.busy, primary_button(label)).clicked() {
                    enter = true;
                }
                if f.busy {
                    ui.spinner();
                }
            });
        });
        if enter {
            submit(f, &api);
        }
        ui.add_space(6.0);
        if language_link(ui) {
            f.error = None;
        }
    });
}
