//! Keeps what is being written in this browser, so that a session that ends, a crash or a
//! reload doesn't lose it. Forgotten once saved, and on logging out.

use bevy::prelude::*;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::api::ApiReply;
use crate::state::{AppState, Session};
use crate::web;

const KEY: &str = "storykeep-draft";

#[derive(Serialize, Deserialize, Default, Clone, PartialEq)]
pub struct Draft {
    /// Whose it is: somebody else may log in here next.
    user: Option<Uuid>,
    /// The new note.
    pub title: String,
    pub body: String,
    /// The item being edited.
    pub edit: Option<EditedItem>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct EditedItem {
    pub item_id: Uuid,
    pub title: String,
    pub body: String,
    pub caption: String,
    pub base: DateTime<Utc>,
}

/// What is being written now (kept up by `items`), and what the browser has of it.
#[derive(Resource, Default)]
pub struct Drafts {
    pub now: Draft,
    kept: Draft,
    due: f32,
}

pub struct DraftsPlugin;

impl Plugin for DraftsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Drafts>()
            .add_systems(Update, keep.run_if(in_state(AppState::Room)))
            .add_systems(Update, forget);
    }
}

/// What this user was writing when they were last here.
pub fn recall(session: &Session) -> Option<Draft> {
    let draft: Draft = serde_json::from_str(&web::recall(KEY)?).ok()?;
    (draft.user.is_some() && draft.user == session.my_id()).then_some(draft)
}

fn keep(mut drafts: ResMut<Drafts>, session: Res<Session>, time: Res<Time<Real>>) {
    drafts.due -= time.delta_secs();
    if drafts.due > 0.0 {
        return;
    }
    drafts.due = 1.0;
    let mut now = drafts.now.clone();
    now.user = session.my_id();
    if now != drafts.kept {
        if let Ok(json) = serde_json::to_string(&now) {
            web::remember(KEY, &json);
        }
        drafts.kept = now;
    }
}

fn forget(mut replies: MessageReader<ApiReply>, mut drafts: ResMut<Drafts>) {
    for reply in replies.read() {
        if matches!(
            reply,
            ApiReply::Logout(_) | ApiReply::AccountDeleted(Ok(()))
        ) {
            *drafts = Drafts::default();
            web::forget(KEY);
        }
    }
}
