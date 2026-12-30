//! Storykeep browser client: a Bevy app rendering metal "memory boxes" on a tabletop,
//! with egui cards floating in the scene for auth, editing, box contents and friends.
//!
//! Only builds for `wasm32-unknown-unknown` (via trunk). On native targets this is a stub
//! so `cargo check --workspace` keeps working without pulling in Bevy.

// Bevy systems routinely take many parameters and complex query types.
#![allow(clippy::too_many_arguments, clippy::type_complexity)]

#[cfg(target_arch = "wasm32")]
mod account;
#[cfg(target_arch = "wasm32")]
mod api;
#[cfg(target_arch = "wasm32")]
mod auth;
#[cfg(target_arch = "wasm32")]
mod boxes;
#[cfg(target_arch = "wasm32")]
mod camera;
#[cfg(target_arch = "wasm32")]
mod capsule;
#[cfg(target_arch = "wasm32")]
mod contents;
#[cfg(target_arch = "wasm32")]
mod drafts;
#[cfg(target_arch = "wasm32")]
mod editor;
#[cfg(target_arch = "wasm32")]
mod images;
#[cfg(target_arch = "wasm32")]
mod items;
#[cfg(any(target_arch = "wasm32", test))]
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod lang;
#[cfg(target_arch = "wasm32")]
mod keys;
#[cfg(target_arch = "wasm32")]
mod live;
#[cfg(target_arch = "wasm32")]
mod map;
#[cfg(target_arch = "wasm32")]
mod model;
#[cfg(target_arch = "wasm32")]
mod panels;
#[cfg(target_arch = "wasm32")]
mod people;
#[cfg(target_arch = "wasm32")]
mod presence;
#[cfg(target_arch = "wasm32")]
mod quality;
#[cfg(target_arch = "wasm32")]
mod scene;
#[cfg(target_arch = "wasm32")]
mod state;
#[cfg(target_arch = "wasm32")]
mod surfaces;
#[cfg(target_arch = "wasm32")]
mod textures;
#[cfg(target_arch = "wasm32")]
mod typing;
#[cfg(target_arch = "wasm32")]
mod ui;
#[cfg(target_arch = "wasm32")]
mod web;

#[cfg(target_arch = "wasm32")]
fn main() {
    use bevy::asset::AssetMetaCheck;
    use bevy::prelude::*;

    console_error_panic_hook::set_once();
    web::restore_language();

    App::new()
        .add_plugins(
            DefaultPlugins
                .set(WindowPlugin {
                    primary_window: Some(Window {
                        title: "Storykeep".into(),
                        canvas: Some("#storykeep".into()),
                        fit_canvas_to_parent: true,
                        // Keep browser default handling: touching the scene then also
                        // takes the keyboard from a real field (`typing.rs`).
                        prevent_default_event_handling: false,
                        ..default()
                    }),
                    ..default()
                })
                .set(AssetPlugin {
                    // We never load .meta files; avoid 404 probes against the server.
                    meta_check: AssetMetaCheck::Never,
                    ..default()
                }),
        )
        .add_plugins(MeshPickingPlugin)
        .add_plugins((
            api::ApiPlugin,
            state::StatePlugin,
            ui::UiPlugin,
            scene::ScenePlugin,
            camera::CameraPlugin,
            auth::AuthPlugin,
            boxes::BoxesPlugin,
            editor::EditorPlugin,
            images::ImagesPlugin,
            items::ItemsPlugin,
            live::LivePlugin,
            contents::ContentsPlugin,
            model::ModelPlugin,
            panels::PanelsPlugin,
            people::PeoplePlugin,
        ))
        .add_plugins((
            presence::PresencePlugin,
            quality::QualityPlugin,
            account::AccountPlugin,
            drafts::DraftsPlugin,
            keys::KeysPlugin,
            typing::TypingPlugin,
        ))
        .run();
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!(
        "storykeep-client only runs in the browser.\n\
         Build it with: cd crates/client && trunk serve (or trunk build --release)"
    );
}
