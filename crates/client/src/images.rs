//! Image cache: photos are decoded in the browser and turned into Bevy `Image`s for the
//! 3D cards inside an opened box (see `contents.rs`).

use std::collections::HashMap;

use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use storykeep_shared::ImageInfo;
use uuid::Uuid;

use crate::api::{Api, ApiReply};
use crate::state::AppState;

pub enum ImageState {
    Loading,
    Ready(ReadyImage),
    Failed,
}

pub struct ReadyImage {
    pub bevy: Handle<Image>,
    pub size: [u32; 2],
}

#[derive(Resource, Default)]
pub struct ImageCache(HashMap<Uuid, ImageState>);

impl ImageCache {
    /// Returns the image state, starting the download on first use. Only marks the
    /// cache as changed when it starts a download, so systems reacting to cache changes
    /// don't run every frame just because the panel looked an image up.
    // Not `entry()`: that would need `DerefMut` (and mark the cache changed) every call.
    #[allow(clippy::map_entry)]
    pub fn load<'a>(
        cache: &'a mut ResMut<ImageCache>,
        info: &ImageInfo,
        api: &Api,
    ) -> &'a ImageState {
        if !cache.0.contains_key(&info.id) {
            api.load_image(info.id, info.url.clone());
            cache.0.insert(info.id, ImageState::Loading);
        }
        let cache: &'a ImageCache = cache;
        cache.0.get(&info.id).unwrap_or(&ImageState::Loading)
    }

    /// Has `start` fetch picture `id` (reported as [`ApiReply::ImageLoaded`]) if it isn't
    /// here or on its way.
    pub fn load_with(cache: &mut ResMut<ImageCache>, id: Uuid, start: impl FnOnce()) {
        if !cache.0.contains_key(&id) {
            start();
            cache.0.insert(id, ImageState::Loading);
        }
    }

    pub fn ready(&self, id: Uuid) -> Option<&ReadyImage> {
        match self.0.get(&id) {
            Some(ImageState::Ready(r)) => Some(r),
            _ => None,
        }
    }
}

pub struct ImagesPlugin;

impl Plugin for ImagesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ImageCache>()
            .add_systems(OnEnter(AppState::Login), clear_cache)
            .add_systems(
                Update,
                handle_image_replies.run_if(in_state(AppState::Room)),
            );
    }
}

fn clear_cache(mut cache: ResMut<ImageCache>) {
    cache.0.clear();
}

fn handle_image_replies(
    mut replies: MessageReader<ApiReply>,
    mut cache: ResMut<ImageCache>,
    mut images: ResMut<Assets<Image>>,
) {
    for reply in replies.read() {
        let ApiReply::ImageLoaded { image_id, result } = reply else {
            continue;
        };
        let state = match result {
            Ok(decoded) => {
                let bevy = images.add(Image::new(
                    Extent3d {
                        width: decoded.width,
                        height: decoded.height,
                        depth_or_array_layers: 1,
                    },
                    TextureDimension::D2,
                    decoded.rgba.clone(),
                    TextureFormat::Rgba8UnormSrgb,
                    RenderAssetUsages::RENDER_WORLD,
                ));
                ImageState::Ready(ReadyImage {
                    bevy,
                    size: [decoded.width, decoded.height],
                })
            }
            Err(e) => {
                warn!("could not load image {image_id}: {e}");
                ImageState::Failed
            }
        };
        cache.0.insert(*image_id, state);
    }
}
