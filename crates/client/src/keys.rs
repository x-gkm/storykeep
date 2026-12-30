//! Working the scene without a mouse: Enter opens the box, Escape puts things down and shuts
//! it, Page Up / Page Down leaf through the boxes, M opens the menu.

use bevy::prelude::*;

use crate::contents::ItemFocus;
use crate::state::{AppState, Room, Selection};
use crate::ui::{UiPointer, UiToggles};

pub struct KeysPlugin;

impl Plugin for KeysPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, keys.run_if(in_state(AppState::Room)));
    }
}

fn keys(
    keys: Res<ButtonInput<KeyCode>>,
    ui: Res<UiPointer>,
    mut toggles: ResMut<UiToggles>,
    mut room: ResMut<Room>,
    mut selection: ResMut<Selection>,
    mut focus: ResMut<ItemFocus>,
) {
    if ui.wants_keyboard {
        return;
    }
    if keys.just_pressed(KeyCode::Escape) {
        // The innermost thing first.
        if toggles.close_menu() {
        } else if focus.selected.is_some() {
            focus.selected = None;
        } else if toggles.people_open {
            toggles.people_open = false;
        } else {
            selection.selected = None;
        }
    }
    if keys.just_pressed(KeyCode::KeyM) {
        toggles.toggle_menu();
    }
    if keys.just_pressed(KeyCode::Enter)
        && selection.selected.is_none()
        && let Some(b) = room.on_table()
    {
        selection.selected = Some(b.id);
    }
    let step = i32::from(keys.just_pressed(KeyCode::PageDown))
        - i32::from(keys.just_pressed(KeyCode::PageUp));
    if step != 0
        && room.boxes.len() > 1
        && let Some(id) = room.neighbour(step as isize)
    {
        selection.selected = None;
        room.put_on_table(id);
    }
}
