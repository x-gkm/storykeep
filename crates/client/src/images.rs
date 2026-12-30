//! Image cache: photos are decoded in the browser and turned into Bevy `Image`s for the
//! 3D cards inside an opened box (see `contents.rs`).

use std::collections::HashMap;
use std::time::Duration;

use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use bevy::time::common_conditions::on_timer;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy_egui::EguiUserTextures;
use storykeep_shared::ImageInfo;
use uuid::Uuid;

use crate::api::{Api, ApiReply};
use crate::state::AppState;

enum ImageState {
    /// Waiting for its turn, or (after failing) for a while.
    Waiting { until: f64, tries: u32 },
    Loading { tries: u32 },
    Ready(ReadyImage),
}

pub struct ReadyImage {
    pub bevy: Handle<Image>,
    pub size: [u32; 2],
}

/// Where a picture comes from.
#[derive(Clone)]
pub enum Source {
    /// One of ours.
    Photo(String),
    /// A tile of a map.
    Tile(String),
    /// The map around a place.
    Map { lat: f64, lon: f64 },
}

struct Entry {
    source: Source,
    state: ImageState,
}

/// Downloads at the same time.
const AT_ONCE: usize = 4;
/// Tries before giving a picture up.
const TRIES: u32 = 5;
/// Pictures kept although nothing shows them any more: each takes megabytes of graphics
/// memory, and phones run out of it.
const SPARE: usize = 24;

#[derive(Resource, Default)]
pub struct ImageCache(HashMap<Uuid, Entry>);

impl ImageCache {
    pub fn load(cache: &mut ResMut<ImageCache>, info: &ImageInfo) {
        Self::load_from(cache, info.id, || Source::Photo(info.url.clone()));
    }

    /// Has picture `id` fetched if it isn't here or on its way. Only marks the cache as
    /// changed when it is new, so systems reacting to changes don't run every frame just
    /// because somebody looked.
    pub fn load_from(cache: &mut ResMut<ImageCache>, id: Uuid, source: impl FnOnce() -> Source) {
        // Not `entry()`: that would need `DerefMut` every call.
        #[allow(clippy::map_entry)]
        if !cache.0.contains_key(&id) {
            let entry = Entry {
                source: source(),
                state: ImageState::Waiting {
                    until: 0.0,
                    tries: 0,
                },
            };
            cache.0.insert(id, entry);
        }
    }

    pub fn ready(&self, id: Uuid) -> Option<&ReadyImage> {
        match &self.0.get(&id)?.state {
            ImageState::Ready(r) => Some(r),
            _ => None,
        }
    }
}

/// Starts what is waiting, a few at a time.
fn fetch(mut cache: ResMut<ImageCache>, time: Res<Time<Real>>, api: Res<Api>) {
    let now = time.elapsed_secs_f64();
    let cache = cache.bypass_change_detection();
    let busy = |e: &&Entry| matches!(e.state, ImageState::Loading { .. });
    let mut free = AT_ONCE.saturating_sub(cache.0.values().filter(busy).count());
    for (id, entry) in &mut cache.0 {
        if free == 0 {
            break;
        }
        if let ImageState::Waiting { until, tries } = entry.state
            && until <= now
            && tries < TRIES
        {
            entry.state = ImageState::Loading { tries: tries + 1 };
            free -= 1;
            match entry.source.clone() {
                Source::Photo(url) => api.load_image(*id, url),
                Source::Tile(url) => api.load_picture(*id, url),
                Source::Map { lat, lon } => api.load_map(*id, lat, lon),
            }
        }
    }
}

/// Lets go of pictures nothing shows, but for a few.
fn tidy(mut cache: ResMut<ImageCache>, mut egui: ResMut<EguiUserTextures>) {
    // Held by nobody but this cache (cards and materials hold them while they show them;
    // egui looks them up again every frame).
    let unused = |e: &Entry| match &e.state {
        ImageState::Ready(ReadyImage {
            bevy: Handle::Strong(h),
            ..
        }) => std::sync::Arc::strong_count(h) == 1,
        _ => false,
    };
    let spare: Vec<Uuid> = cache
        .0
        .iter()
        .filter(|(_, e)| unused(e))
        .map(|(id, _)| *id)
        .collect();
    if spare.len() <= SPARE * 2 {
        return;
    }
    let cache = cache.bypass_change_detection();
    for id in &spare[SPARE..] {
        if let Some(Entry {
            state: ImageState::Ready(r),
            ..
        }) = cache.0.remove(id)
        {
            egui.remove_image(r.bevy.id());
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
                (handle_image_replies, fetch, tidy.run_if(on_timer(Duration::from_secs(5))))
                    .chain()
                    .run_if(in_state(AppState::Room)),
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
    time: Res<Time<Real>>,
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
                let tries = match cache.0.get(image_id).map(|e| &e.state) {
                    Some(ImageState::Loading { tries }) => *tries,
                    _ => 1,
                };
                ImageState::Waiting {
                    until: time.elapsed_secs_f64() + 3.0 * f64::from(1 << tries),
                    tries,
                }
            }
        };
        // (Gone if it is somebody else's table by now.)
        if let Some(entry) = cache.0.get_mut(image_id) {
            entry.state = state;
        }
    }
}
