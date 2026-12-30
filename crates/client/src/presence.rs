//! Who else is looking into my boxes right now: tells the server which box is open here
//! and keeps who has which open, for the box card and the name tags.

use std::collections::HashMap;

use bevy::prelude::*;
use storykeep_shared::{BoxPresence, ServerEvent};
use uuid::Uuid;

use crate::api::{Api, ApiReply};
use crate::lang::tf;
use crate::state::{AppState, Selection, Session};

#[derive(Resource, Default)]
pub struct Presence {
    here: HashMap<Uuid, BoxPresence>,
    /// The live socket is open (the server ties presence to it).
    live: bool,
    /// What the server was last told; `None`: nothing yet on this socket.
    told: Option<Option<Uuid>>,
    /// One request at a time, or they could overtake each other.
    busy: bool,
}

impl Presence {
    /// Takes what is newer than what is known.
    fn learn(&mut self, new: &BoxPresence) {
        if self
            .here
            .get(&new.box_id)
            .is_none_or(|old| old.version <= new.version)
        {
            self.here.insert(new.box_id, new.clone());
        }
    }

    /// "Ada is here", for the others who have the box open.
    pub fn line(&self, box_id: Uuid, session: &Session) -> Option<String> {
        let me = session.my_id();
        let names: Vec<&str> = self
            .here
            .get(&box_id)?
            .users
            .iter()
            .filter(|u| Some(u.id) != me)
            .map(|u| u.display_name.as_str())
            .collect();
        match names.len() {
            0 => None,
            1 => Some(tf("{} is here", &[&names[0]])),
            _ => Some(tf("{} are here", &[&names.join(", ")])),
        }
    }
}

pub struct PresencePlugin;

impl Plugin for PresencePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Presence>()
            .add_systems(OnExit(AppState::Room), |mut p: ResMut<Presence>| {
                *p = Presence::default();
            })
            .add_systems(
                Update,
                (hear, tell).chain().run_if(in_state(AppState::Room)),
            );
    }
}

fn hear(mut replies: MessageReader<ApiReply>, mut presence: ResMut<Presence>) {
    for reply in replies.read() {
        match reply {
            ApiReply::LiveConnected => {
                presence.live = true;
                presence.told = None;
                presence.here.clear();
            }
            ApiReply::Presence(result) => {
                presence.busy = false;
                if let Ok(all) = result {
                    for p in all {
                        presence.learn(p);
                    }
                }
            }
            ApiReply::Live(ServerEvent::Presence(p)) => {
                presence.learn(p);
            }
            _ => {}
        }
    }
}

fn tell(mut presence: ResMut<Presence>, selection: Res<Selection>, api: Res<Api>) {
    if presence.live && !presence.busy && presence.told != Some(selection.selected) {
        presence.told = Some(selection.selected);
        presence.busy = true;
        api.set_presence(selection.selected);
    }
}
