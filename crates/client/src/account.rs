//! "My account": changing the password, signing out elsewhere, deleting the account. Like
//! the login form these are real forms in `index.html`.

use bevy::prelude::*;
use storykeep_shared::limits;

use crate::api::{Api, ApiReply};
use crate::lang::{t, tf};
use crate::state::{AppState, Session, Toasts};
use crate::web::{self, FormEvents};

#[derive(Clone, Copy, PartialEq)]
enum Did {
    Change,
    SignOut,
    Delete,
    Close,
    Key,
}

#[derive(Resource)]
pub struct Account {
    did: FormEvents<Did>,
    open: bool,
    /// Asked whether to really delete the account.
    sure: bool,
    busy: bool,
}

pub struct AccountPlugin;

impl Plugin for AccountPlugin {
    fn build(&self, app: &mut App) {
        let did = FormEvents::default();
        did.on("account-password-form", "submit", Did::Change);
        did.on("account-delete-form", "submit", Did::Delete);
        did.on("account-sign-out", "click", Did::SignOut);
        did.on("account-close", "click", Did::Close);
        did.on_key("account", "Escape", Did::Key);
        app.insert_resource(Account {
            did,
            open: false,
            sure: false,
            busy: false,
        })
        .add_systems(Update, (work, hear).run_if(in_state(AppState::Room)))
        .add_systems(OnExit(AppState::Room), |mut a: ResMut<Account>| a.close());
    }
}

impl Account {
    pub fn open(&mut self, session: &Session) {
        let Some(me) = &session.me else {
            return;
        };
        self.open = true;
        self.sure = false;
        self.busy = false;
        for (id, text) in [
            ("account-title", t("My account")),
            ("account-password-title", t("Change password")),
            ("account-current-label", t("Current password")),
            ("account-new-label", t("New password")),
            ("account-change", t("Change password")),
            ("account-devices-title", t("Other devices")),
            ("account-sign-out", t("Sign out everywhere else")),
            ("account-delete-title", t("Delete account")),
            (
                "account-delete-hint",
                t("Deletes your boxes, notes and photos for good, also from boxes you share. Type your password to go on."),
            ),
            ("account-delete", t("Delete my account\u{2026}")),
            ("account-close", t("Close")),
            ("account-error", ""),
            ("account-good", ""),
        ] {
            web::set_text(id, text);
        }
        web::set_text(
            "account-sub",
            &format!("{} \u{00b7} {}", me.username, me.display_name),
        );
        web::set_input("account-username", &me.username);
        web::set_attribute("account-delete-password", "aria-label", t("Password"));
        self.clear();
        web::show("account", true);
        web::focus("account-current");
    }

    fn clear(&self) {
        for id in ["account-current", "account-new", "account-delete-password"] {
            web::set_input(id, "");
        }
    }

    fn close(&mut self) {
        if self.open {
            self.open = false;
            self.clear();
            web::show("account", false);
            web::focus("storykeep");
        }
    }

    fn say(&mut self, error: &str, good: &str) {
        self.busy = false;
        web::set_text("account-error", error);
        web::set_text("account-good", good);
    }
}

fn work(mut account: ResMut<Account>, api: Res<Api>) {
    while let Some(did) = account.did.next() {
        if did == Did::Close || did == Did::Key {
            account.close();
            continue;
        }
        if account.busy {
            continue;
        }
        account.say("", "");
        match did {
            Did::Change => {
                let new = web::input("account-new");
                if new.chars().count() < limits::PASSWORD_MIN {
                    let min = tf(
                        "Password must be at least {} characters",
                        &[&limits::PASSWORD_MIN],
                    );
                    account.say(&min, "");
                    continue;
                }
                api.change_password(web::input("account-current"), new);
            }
            Did::SignOut => api.sign_out_elsewhere(),
            Did::Delete if !account.sure => {
                account.sure = true;
                web::set_text(
                    "account-delete",
                    t("Yes, delete everything for good"),
                );
                continue;
            }
            Did::Delete => api.delete_account(web::input("account-delete-password")),
            Did::Close | Did::Key => {}
        }
        account.busy = true;
    }
}

fn hear(
    mut replies: MessageReader<ApiReply>,
    mut account: ResMut<Account>,
    mut toasts: ResMut<Toasts>,
    mut next: ResMut<NextState<AppState>>,
) {
    for reply in replies.read() {
        match reply {
            ApiReply::PasswordChanged(Ok(())) => {
                account.clear();
                account.say("", t("Your password is changed. Other devices were signed out."));
            }
            ApiReply::SignedOutElsewhere(Ok(())) => {
                account.say("", t("Signed out everywhere else."));
            }
            ApiReply::AccountDeleted(Ok(())) => {
                account.close();
                toasts.info(t("Your account is deleted"));
                next.set(AppState::Login);
            }
            ApiReply::PasswordChanged(Err(e))
            | ApiReply::SignedOutElsewhere(Err(e))
            | ApiReply::AccountDeleted(Err(e)) => {
                account.say(&e.message, "");
            }
            _ => {}
        }
    }
}
