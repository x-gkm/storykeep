//! Session check on startup, logging in and registering, logout. The form is a real one in
//! `index.html`, over the scene: password managers, phone keyboards and screen readers
//! need that.

use bevy::prelude::*;
use storykeep_shared::{LoginRequest, RegisterRequest, limits};

use crate::api::{Api, ApiReply};
use crate::lang::{self, Lang, t, tf};
use crate::state::{AppState, Session, Toasts};
use crate::web::{self, FormEvents};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Tab {
    #[default]
    Login,
    Register,
}

#[derive(Clone, Copy, PartialEq)]
enum Did {
    Submit,
    Switch,
    Language,
}

#[derive(Resource)]
struct AuthForm {
    did: FormEvents<Did>,
    tab: Tab,
    busy: bool,
    error: Option<String>,
    /// What the page shows now, to touch it only when that changes.
    drawn: Option<(Tab, Lang, bool, Option<String>)>,
}

/// Finding out whether we are still logged in.
#[derive(Resource, Default)]
pub struct SessionCheck {
    /// Seconds until the server is asked again, and how long the wait after that is.
    retry_in: Option<f32>,
    wait: f32,
}

impl SessionCheck {
    /// The server couldn't be reached so far.
    pub fn failing(&self) -> bool {
        self.wait > 0.0
    }
}

pub struct AuthPlugin;

impl Plugin for AuthPlugin {
    fn build(&self, app: &mut App) {
        let did = FormEvents::default();
        did.on("auth-form", "submit", Did::Submit);
        did.on("auth-switch", "click", Did::Switch);
        did.on("auth-language", "click", Did::Language);
        app.insert_resource(AuthForm {
            did,
            tab: Tab::Login,
            busy: false,
            error: None,
            drawn: None,
        })
        .init_resource::<SessionCheck>()
        .add_systems(OnEnter(AppState::Boot), |api: Res<Api>| api.check_session())
        .add_systems(OnEnter(AppState::Login), open_form)
        .add_systems(OnExit(AppState::Login), close_form)
        .add_systems(Update, (handle_auth_replies, check_again))
        .add_systems(
            Update,
            (work_form, draw_form)
                .chain()
                .run_if(in_state(AppState::Login)),
        );
    }
}

fn open_form(mut form: ResMut<AuthForm>) {
    form.busy = false;
    form.drawn = None;
    web::set_input("auth-password", "");
    web::show("auth", true);
    web::focus("auth-username");
}

fn close_form() {
    web::show("auth", false);
    web::set_input("auth-password", "");
    web::focus("storykeep");
}

fn check_again(time: Res<Time<Real>>, mut check: ResMut<SessionCheck>, api: Res<Api>) {
    if let Some(left) = check.retry_in {
        let left = left - time.delta_secs();
        check.retry_in = (left > 0.0).then_some(left);
        if left <= 0.0 {
            api.check_session();
        }
    }
}

fn handle_auth_replies(
    mut replies: MessageReader<ApiReply>,
    mut session: ResMut<Session>,
    mut form: ResMut<AuthForm>,
    mut check: ResMut<SessionCheck>,
    mut next: ResMut<NextState<AppState>>,
    mut toasts: ResMut<Toasts>,
) {
    for reply in replies.read() {
        match reply {
            ApiReply::Session(result) => match result {
                Ok(me) => {
                    *check = SessionCheck::default();
                    session.me = Some(me.clone());
                    next.set(AppState::Room);
                }
                Err(e) if e.is_unauthorized() => {
                    *check = SessionCheck::default();
                    next.set(AppState::Login);
                }
                // The server is away for a moment: that says nothing about the session.
                Err(e) => {
                    warn!("could not check the session: {e}");
                    check.wait = (check.wait * 2.0).clamp(2.0, 20.0);
                    check.retry_in = Some(check.wait);
                }
            },
            ApiReply::Login(result) | ApiReply::Register(result) => {
                form.busy = false;
                match result {
                    Ok(me) => {
                        form.error = None;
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
fn validate(tab: Tab, username: &str, password: &str, display: &str, find: &str) -> Option<String> {
    let len = |s: &str| s.trim().chars().count();
    if !(limits::USERNAME_MIN..=limits::USERNAME_MAX).contains(&len(username)) {
        return Some(tf(
            "Username must be {}\u{2013}{} characters",
            &[&limits::USERNAME_MIN, &limits::USERNAME_MAX],
        ));
    }
    let pw = password.chars().count();
    if tab == Tab::Login {
        return (pw == 0).then(|| t("Please enter your password").into());
    }
    if !(limits::PASSWORD_MIN..=limits::PASSWORD_MAX).contains(&pw) {
        return Some(tf(
            "Password must be at least {} characters",
            &[&limits::PASSWORD_MIN],
        ));
    }
    if !(1..=limits::DISPLAY_NAME_MAX).contains(&len(display)) {
        return Some(t("Please choose a display name").into());
    }
    if !(limits::FIND_NAME_MIN..=limits::FIND_NAME_MAX).contains(&len(find)) {
        return Some(tf(
            "Find name must be {}\u{2013}{} characters",
            &[&limits::FIND_NAME_MIN, &limits::FIND_NAME_MAX],
        ));
    }
    None
}

fn work_form(mut form: ResMut<AuthForm>, api: Res<Api>) {
    while let Some(did) = form.did.next() {
        match did {
            Did::Language => {
                web::choose_language(lang::get().other());
                form.error = None;
            }
            Did::Switch => {
                form.tab = match form.tab {
                    Tab::Login => Tab::Register,
                    Tab::Register => Tab::Login,
                };
                form.error = None;
            }
            Did::Submit if form.busy => {}
            Did::Submit => {
                let [username, password, display_name, find_name] =
                    ["auth-username", "auth-password", "auth-display", "auth-find"]
                        .map(web::input);
                form.error = validate(form.tab, &username, &password, &display_name, &find_name);
                if form.error.is_some() {
                    continue;
                }
                form.busy = true;
                let username = username.trim().to_owned();
                match form.tab {
                    Tab::Login => api.login(&LoginRequest { username, password }),
                    Tab::Register => api.register(&RegisterRequest {
                        username,
                        password,
                        display_name: display_name.trim().to_owned(),
                        find_name: find_name.trim().to_owned(),
                    }),
                }
            }
        }
    }
}

fn draw_form(mut form: ResMut<AuthForm>) {
    let now = (form.tab, lang::get(), form.busy, form.error.clone());
    if form.drawn.as_ref() == Some(&now) {
        return;
    }
    let register = form.tab == Tab::Register;
    let (title, sub, submit, switch) = if register {
        (
            t("Welcome to Your Memory Box"),
            t("Become a keeper of stories"),
            t("Save & Continue to My Boxes"),
            t("I have an account"),
        )
    } else {
        (
            t("Welcome back, Keeper"),
            t("Open your memory boxes"),
            t("Open My Memory Boxes"),
            t("Create an account"),
        )
    };
    for (id, text) in [
        ("auth-title", title),
        ("auth-submit", submit),
        ("auth-switch", switch),
        ("auth-language", lang::get().other().name()),
        ("auth-username-label", t("Username")),
        ("auth-password-label", t("Password")),
        ("auth-display-label", t("Display Name (what friends see)")),
        ("auth-find-label", t("Find Name (only friends would know)")),
        (
            "auth-find-hint",
            t("Friends connect with you by typing your find name exactly."),
        ),
        (
            "auth-forgot",
            if register {
                t("There is no e-mail to reset a password with: keep it somewhere safe.")
            } else {
                t("Forgot your password? Whoever runs this site can give you a new one.")
            },
        ),
        ("auth-error", form.error.as_deref().unwrap_or_default()),
    ] {
        web::set_text(id, text);
    }
    web::set_text("auth-sub", &lang::uppercase(sub));
    web::show("auth-more", register);
    web::set_attribute(
        "auth-password",
        "autocomplete",
        if register {
            "new-password"
        } else {
            "current-password"
        },
    );
    web::enable("auth-submit", !form.busy);
    form.drawn = Some(now);
}
