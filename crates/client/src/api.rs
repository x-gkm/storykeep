//! Typed API client. Requests run as browser futures; their results come back into the
//! ECS as [`ApiReply`] messages, drained from a channel once per frame.

use bevy::prelude::*;
use serde::{Serialize, de::DeserializeOwned};
use storykeep_shared::{
       BoxDetail, BoxItem, BoxPlacement, BoxPresence, BoxRole, CommentRequest, PresenceRequest,
    ChangePasswordRequest, DeleteAccountRequest, ImageUsage, SealRequest, TrashedBox, TrashedFrom, TrashedItem, ConnectRequest, Connection, CreateBoxRequest,
    CreateItemRequest, ImageInfo, ItemTransform, LoginRequest, Me, MemoryBox, PublicUser,
    RegisterRequest, ServerEvent, ShareRequest, UpdateBoxRequest, UpdateItemRequest,
};
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::map::Found;
use wasm_bindgen_futures::spawn_local;

use crate::web::{self, Body, DecodedImage, HttpFailure};

pub type ApiResult<T> = Result<T, HttpFailure>;

/// Every finished request, tagged with enough context to ignore stale replies.
#[derive(Message, Debug)]
pub enum ApiReply {
    /// Startup session check (`GET /api/me`).
    Session(ApiResult<Me>),
    Login(ApiResult<Me>),
    Register(ApiResult<Me>),
    Logout(ApiResult<()>),
    /// Some authenticated request got a 401: the session is gone.
    SessionExpired,

    /// Everything on my tabletop: my boxes and the ones shared with me.
    Boxes(ApiResult<Vec<MemoryBox>>),
    BoxCreated(ApiResult<MemoryBox>),
    BoxSaved {
        id: Uuid,
        seq: u64,
        result: ApiResult<MemoryBox>,
    },
    BoxDeleted {
        id: Uuid,
        result: ApiResult<()>,
    },
    /// A box shared with me is off my table (I unshared it from myself).
    BoxLeft {
        id: Uuid,
        result: ApiResult<()>,
    },
    BoxDetail {
        id: Uuid,
        result: ApiResult<BoxDetail>,
    },
    /// A box was put somewhere on my table (or back in line: `PUT`/`DELETE …/placement`).
    BoxPlaced {
        id: Uuid,
        result: ApiResult<()>,
    },
    ShareChanged {
        box_id: Uuid,
        user: PublicUser,
        /// What they may do now; `None`: not shared with them any more.
        role: Option<BoxRole>,
        result: ApiResult<()>,
    },

    ItemCreated {
        box_id: Uuid,
        result: ApiResult<BoxItem>,
    },
    ItemUpdated {
        box_id: Uuid,
        result: ApiResult<BoxItem>,
    },
    ItemDeleted {
        box_id: Uuid,
        item_id: Uuid,
        result: ApiResult<()>,
    },
    /// An item was given a comment, or lost one.
    ItemCommented {
        box_id: Uuid,
        result: ApiResult<BoxItem>,
    },
    /// A deleted item is back in its box.
    ItemRestored {
        box_id: Uuid,
        result: ApiResult<BoxItem>,
    },
    /// The deleted items of a box that I can put back.
    BoxTrash {
        box_id: Uuid,
        result: ApiResult<Vec<TrashedItem>>,
    },
    /// Something was deleted for good: from the trash of a box, or a box of mine.
    Purged {
        box_id: Option<Uuid>,
        result: ApiResult<()>,
    },
    /// How much my photos take up.
    ImageUsage(ApiResult<ImageUsage>),
    PasswordChanged(ApiResult<()>),
    SignedOutElsewhere(ApiResult<()>),
    AccountDeleted(ApiResult<()>),
    /// My deleted boxes.
    Trash(ApiResult<Vec<TrashedBox>>),
    /// What was deleted from the boxes on my table.
    TrashItems(ApiResult<Vec<TrashedFrom>>),
    BoxRestored(ApiResult<MemoryBox>),
    /// A box was sealed as a time capsule, or opened.
    BoxSealed {
        id: Uuid,
        result: ApiResult<MemoryBox>,
    },
    /// Places found by name (see `map`), and where I am.
    PlacesFound(Result<Vec<Found>, String>),
    Located(Result<(f64, f64), String>),
    /// Who has which of my boxes open.
    Presence(ApiResult<Vec<BoxPresence>>),

    /// An item was moved (`PUT …/transform`).
    ItemMoved {
        box_id: Uuid,
        item_id: Uuid,
        result: ApiResult<BoxItem>,
    },
    /// An item was given a heart, or its letter opened.
    ItemPlaced {
        box_id: Uuid,
        result: ApiResult<BoxItem>,
    },
    /// A file was picked and its upload started.
    UploadStarted {
        box_id: Uuid,
    },
    ImageUploaded {
        box_id: Uuid,
        caption: String,
        result: ApiResult<ImageInfo>,
    },
    ImageLoaded {
        image_id: Uuid,
        result: ApiResult<DecodedImage>,
    },

    Connections(ApiResult<Vec<Connection>>),
    ConnectionRequested(ApiResult<Connection>),
    ConnectionAccepted(ApiResult<Connection>),
    ConnectionRemoved {
        id: Uuid,
        result: ApiResult<()>,
    },

    /// Somebody (or I, in another tab) changed something (see `live`).
    Live(ServerEvent),
    /// The live socket is open and requests carry its id.
    LiveConnected,
    /// The live socket dropped; it is being opened again.
    LiveLost,
    /// The server has a newer client than this one.
    Outdated,
    /// The live socket is back after dropping: events may have been missed, so
    /// everything shown is fetched again.
    LiveReconnected,
}

#[derive(Resource, Clone)]
pub struct Api {
    tx: async_channel::Sender<ApiReply>,
}

#[derive(Resource)]
struct ApiInbox(async_channel::Receiver<ApiReply>);

pub struct ApiPlugin;

impl Plugin for ApiPlugin {
    fn build(&self, app: &mut App) {
        let (tx, rx) = async_channel::unbounded();
        app.insert_resource(Api { tx })
            .insert_resource(ApiInbox(rx))
            .add_message::<ApiReply>()
            .add_systems(PreUpdate, drain_inbox);
    }
}

fn drain_inbox(inbox: Res<ApiInbox>, mut replies: MessageWriter<ApiReply>) {
    while let Ok(reply) = inbox.0.try_recv() {
        replies.write(reply);
    }
}

/// Whether a 401 on this request means "session expired, go to login".
#[derive(Clone, Copy, PartialEq, Eq)]
enum Auth {
    Required,
    /// Login / session probe: a 401 is an expected answer, handled by the caller.
    Optional,
}

fn json<T: Serialize>(value: &T) -> Body {
    Body::Json(serde_json::to_string(value).unwrap_or_default())
}

async fn send_json<T: DeserializeOwned>(method: &str, path: &str, body: Body) -> ApiResult<T> {
    let response = web::fetch(method, path, body).await?;
    let text = web::response_text(&response).await?;
    // 204 / empty bodies deserialize as `null` (i.e. into `()`).
    let text = if text.trim().is_empty() {
        "null"
    } else {
        &text
    };
    serde_json::from_str(text)
        .map_err(|e| HttpFailure::network(format!("Unexpected server response: {e}")))
}

/// `value` as a `T`, or nothing if it is of a kind this client doesn't know yet: a tab left
/// open while the server got newer shows the rest.
fn known<T: DeserializeOwned>(value: serde_json::Value) -> Option<T> {
    serde_json::from_value(value)
        .inspect_err(|e| warn!("left out something unknown: {e}"))
        .ok()
}

/// Leaves items of an unknown kind out of the list `key` of `object`.
fn known_items(mut object: serde_json::Value, key: &str) -> serde_json::Value {
    if let Some(items) = object.get_mut(key).and_then(|v| v.as_array_mut()) {
        items.retain(|i| known::<BoxItem>(i.clone()).is_some());
    }
    object
}

impl Api {
    /// For tasks of their own that report into the same inbox (the live socket).
    pub fn reply_sender(&self) -> async_channel::Sender<ApiReply> {
        self.tx.clone()
    }

    fn spawn<T: DeserializeOwned + 'static>(
        &self,
        method: &'static str,
        path: String,
        body: Body,
        auth: Auth,
        wrap: impl FnOnce(ApiResult<T>) -> ApiReply + 'static,
    ) {
        let tx = self.tx.clone();
        spawn_local(async move {
            let result = send_json::<T>(method, &path, body).await;
            let expired =
                auth == Auth::Required && matches!(&result, Err(e) if e.is_unauthorized());
            let _ = tx.send(wrap(result)).await;
            if expired {
                let _ = tx.send(ApiReply::SessionExpired).await;
            }
        });
    }

    // --- auth -------------------------------------------------------------------------

    pub fn check_session(&self) {
        self.spawn(
            "GET",
            "/api/me".into(),
            Body::Empty,
            Auth::Optional,
            ApiReply::Session,
        );
    }

    pub fn login(&self, req: &LoginRequest) {
        self.spawn(
            "POST",
            "/api/auth/login".into(),
            json(req),
            Auth::Optional,
            ApiReply::Login,
        );
    }

    pub fn register(&self, req: &RegisterRequest) {
        self.spawn(
            "POST",
            "/api/auth/register".into(),
            json(req),
            Auth::Optional,
            ApiReply::Register,
        );
    }

    pub fn logout(&self) {
        self.spawn(
            "POST",
            "/api/auth/logout".into(),
            Body::Empty,
            Auth::Optional,
            ApiReply::Logout,
        );
    }

    // --- boxes ------------------------------------------------------------------------

    /// Loads my boxes and the boxes shared with me.
    pub fn load_boxes(&self) {
        self.spawn(
            "GET",
            "/api/boxes".into(),
            Body::Empty,
            Auth::Required,
            |result: ApiResult<Vec<serde_json::Value>>| {
                ApiReply::Boxes(result.map(|boxes| {
                    let boxes = boxes.into_iter().map(|b| known_items(b, "on_lid"));
                    boxes.filter_map(known).collect()
                }))
            },
        );
    }

    pub fn create_box(&self, req: &CreateBoxRequest) {
        self.spawn(
            "POST",
            "/api/boxes".into(),
            json(req),
            Auth::Required,
            ApiReply::BoxCreated,
        );
    }

    pub fn update_box(&self, id: Uuid, seq: u64, req: &UpdateBoxRequest) {
        self.spawn(
            "PATCH",
            format!("/api/boxes/{id}"),
            json(req),
            Auth::Required,
            move |result| ApiReply::BoxSaved { id, seq, result },
        );
    }

    pub fn delete_box(&self, id: Uuid) {
        self.spawn(
            "DELETE",
            format!("/api/boxes/{id}"),
            Body::Empty,
            Auth::Required,
            move |result| ApiReply::BoxDeleted { id, result },
        );
    }

    /// Puts a box somewhere on my table; `None` lets it be laid out automatically.
    pub fn place_box(&self, id: Uuid, placement: Option<&BoxPlacement>) {
        let path = format!("/api/boxes/{id}/placement");
        let (method, body) = match placement {
            Some(p) => ("PUT", json(p)),
            None => ("DELETE", Body::Empty),
        };
        self.spawn(method, path, body, Auth::Required, move |result| {
            ApiReply::BoxPlaced { id, result }
        });
    }

    pub fn load_box(&self, id: Uuid) {
        self.spawn(
            "GET",
            format!("/api/boxes/{id}"),
            Body::Empty,
            Auth::Required,
            move |result: ApiResult<serde_json::Value>| ApiReply::BoxDetail {
                id,
                result: result.and_then(|detail| {
                    let detail = known_items(known_items(detail, "on_lid"), "items");
                    serde_json::from_value(detail)
                        .map_err(|e| HttpFailure::network(format!("Unexpected server response: {e}")))
                }),
            },
        );
    }

    /// Shares a box with a friend (or changes their role); `None` takes it away again.
    pub fn set_share(&self, box_id: Uuid, user: PublicUser, role: Option<BoxRole>) {
        let (method, body) = match role {
            Some(role) => ("PUT", json(&ShareRequest { role })),
            None => ("DELETE", Body::Empty),
        };
        let path = format!("/api/boxes/{box_id}/shares/{}", user.id);
        self.spawn(method, path, body, Auth::Required, move |result| {
            ApiReply::ShareChanged {
                box_id,
                user,
                role,
                result,
            }
        });
    }

    /// Takes a box shared with me off my table (unshares it from myself).
    pub fn leave_box(&self, box_id: Uuid, me: Uuid) {
        self.spawn(
            "DELETE",
            format!("/api/boxes/{box_id}/shares/{me}"),
            Body::Empty,
            Auth::Required,
            move |result| ApiReply::BoxLeft { id: box_id, result },
        );
    }

    // --- items ------------------------------------------------------------------------

    pub fn create_item(&self, box_id: Uuid, req: &CreateItemRequest) {
        self.spawn(
            "POST",
            format!("/api/boxes/{box_id}/items"),
            json(req),
            Auth::Required,
            move |result| ApiReply::ItemCreated { box_id, result },
        );
    }

    pub fn update_item(&self, box_id: Uuid, item_id: Uuid, req: &UpdateItemRequest) {
        self.spawn(
            "PATCH",
            format!("/api/boxes/{box_id}/items/{item_id}"),
            json(req),
            Auth::Required,
            move |result| ApiReply::ItemUpdated { box_id, result },
        );
    }

    /// Moves an item inside its box.
    pub fn place_item(&self, box_id: Uuid, item_id: Uuid, transform: &ItemTransform) {
        self.spawn(
            "PUT",
            format!("/api/boxes/{box_id}/items/{item_id}/transform"),
            json(transform),
            Auth::Required,
            move |result| ApiReply::ItemMoved {
                box_id,
                item_id,
                result,
            },
        );
    }

    pub fn delete_item(&self, box_id: Uuid, item_id: Uuid) {
        self.spawn(
            "DELETE",
            format!("/api/boxes/{box_id}/items/{item_id}"),
            Body::Empty,
            Auth::Required,
            move |result| ApiReply::ItemDeleted {
                box_id,
                item_id,
                result,
            },
        );
    }

    /// Gives an item my heart, or takes it back.
    pub fn heart_item(&self, box_id: Uuid, item_id: Uuid, on: bool) {
        self.spawn(
            if on { "PUT" } else { "DELETE" },
            format!("/api/boxes/{box_id}/items/{item_id}/heart"),
            Body::Empty,
            Auth::Required,
            move |result| ApiReply::ItemPlaced { box_id, result },
        );
    }

    pub fn comment_item(&self, box_id: Uuid, item_id: Uuid, body: String) {
        self.spawn(
            "POST",
            format!("/api/boxes/{box_id}/items/{item_id}/comments"),
            json(&CommentRequest { body }),
            Auth::Required,
            move |result| ApiReply::ItemCommented { box_id, result },
        );
    }

    pub fn delete_comment(&self, box_id: Uuid, item_id: Uuid, comment: Uuid) {
        self.spawn(
            "DELETE",
            format!("/api/boxes/{box_id}/items/{item_id}/comments/{comment}"),
            Body::Empty,
            Auth::Required,
            move |result| ApiReply::ItemPlaced { box_id, result },
        );
    }

    // --- my account ---------------------------------------------------------------------

    pub fn change_password(&self, current: String, new: String) {
        self.spawn(
            "POST",
            "/api/me/password".into(),
            json(&ChangePasswordRequest { current, new }),
            Auth::Required,
            ApiReply::PasswordChanged,
        );
    }

    pub fn sign_out_elsewhere(&self) {
        self.spawn(
            "DELETE",
            "/api/me/sessions".into(),
            Body::Empty,
            Auth::Required,
            ApiReply::SignedOutElsewhere,
        );
    }

    pub fn delete_account(&self, password: String) {
        self.spawn(
            "DELETE",
            "/api/me".into(),
            json(&DeleteAccountRequest { password }),
            Auth::Required,
            ApiReply::AccountDeleted,
        );
    }

    // --- deleted things ---------------------------------------------------------------

    pub fn load_box_trash(&self, box_id: Uuid) {
        self.spawn(
            "GET",
            format!("/api/boxes/{box_id}/trash"),
            Body::Empty,
            Auth::Required,
            move |result| ApiReply::BoxTrash { box_id, result },
        );
    }

    pub fn restore_item(&self, box_id: Uuid, item_id: Uuid) {
        self.spawn(
            "POST",
            format!("/api/boxes/{box_id}/items/{item_id}/restore"),
            Body::Empty,
            Auth::Required,
            move |result| ApiReply::ItemRestored { box_id, result },
        );
    }

    /// Deletes a deleted item for good.
    pub fn purge_item(&self, box_id: Uuid, item_id: Uuid) {
        self.spawn(
            "DELETE",
            format!("/api/boxes/{box_id}/trash/{item_id}"),
            Body::Empty,
            Auth::Required,
            move |result| ApiReply::Purged {
                box_id: Some(box_id),
                result,
            },
        );
    }

    /// Deletes a deleted box for good.
    pub fn purge_box(&self, id: Uuid) {
        self.spawn(
            "DELETE",
            format!("/api/trash/{id}"),
            Body::Empty,
            Auth::Required,
            |result| ApiReply::Purged {
                box_id: None,
                result,
            },
        );
    }

    pub fn load_usage(&self) {
        self.spawn(
            "GET",
            "/api/images/usage".into(),
            Body::Empty,
            Auth::Required,
            ApiReply::ImageUsage,
        );
    }

    pub fn load_trash(&self) {
        self.spawn(
            "GET",
            "/api/trash".into(),
            Body::Empty,
            Auth::Required,
            ApiReply::Trash,
        );
        self.spawn(
            "GET",
            "/api/trash/items".into(),
            Body::Empty,
            Auth::Required,
            ApiReply::TrashItems,
        );
    }

    pub fn restore_box(&self, id: Uuid) {
        self.spawn(
            "POST",
            format!("/api/boxes/{id}/restore"),
            Body::Empty,
            Auth::Required,
            ApiReply::BoxRestored,
        );
    }

    // --- time capsules, letters ---------------------------------------------------------

    pub fn seal_box(&self, id: Uuid, opens_at: DateTime<Utc>) {
        self.spawn(
            "POST",
            format!("/api/boxes/{id}/seal"),
            json(&SealRequest { opens_at }),
            Auth::Required,
            move |result| ApiReply::BoxSealed { id, result },
        );
    }

    pub fn open_capsule(&self, id: Uuid) {
        self.spawn(
            "POST",
            format!("/api/boxes/{id}/open"),
            Body::Empty,
            Auth::Required,
            move |result| ApiReply::BoxSealed { id, result },
        );
    }

    pub fn open_letter(&self, box_id: Uuid, item_id: Uuid) {
        self.spawn(
            "POST",
            format!("/api/boxes/{box_id}/items/{item_id}/open"),
            Body::Empty,
            Auth::Required,
            move |result| ApiReply::ItemPlaced { box_id, result },
        );
    }

    // --- maps ---------------------------------------------------------------------------

    /// Fetches a picture from another site into the image cache.
    pub fn load_picture(&self, key: Uuid, url: String) {
        let tx = self.tx.clone();
        spawn_local(async move {
            let result = async {
                let response = web::fetch_elsewhere(&url).await?;
                web::decode_image(web::response_blob(&response).await?).await
            }
            .await;
            let _ = tx
                .send(ApiReply::ImageLoaded {
                    image_id: key,
                    result,
                })
                .await;
        });
    }

    /// Draws the map picture of a place into the image cache.
    pub fn load_map(&self, key: Uuid, lat: f64, lon: f64) {
        let tx = self.tx.clone();
        spawn_local(async move {
            let result = web::render_map(lat, lon).await;
            let _ = tx
                .send(ApiReply::ImageLoaded {
                    image_id: key,
                    result,
                })
                .await;
        });
    }

    pub fn search_place(&self, query: String) {
        #[derive(serde::Deserialize)]
        struct Hit {
            display_name: String,
            lat: String,
            lon: String,
        }
        let tx = self.tx.clone();
        spawn_local(async move {
            let result = async {
                let url = format!(
                    "https://nominatim.openstreetmap.org/search?format=jsonv2&limit=4&accept-language={}&q={}",
                    crate::lang::get().code(),
                    js_sys::encode_uri_component(&query)
                );
                let response = web::fetch_elsewhere(&url).await?;
                let text = web::response_text(&response).await?;
                let hits: Vec<Hit> = serde_json::from_str(&text)
                    .map_err(|e| HttpFailure::network(e.to_string()))?;
                Ok::<_, HttpFailure>(hits)
            }
            .await
            .map(|hits| {
                hits.into_iter()
                    .filter_map(|h| {
                        Some(Found {
                            name: h.display_name,
                            lat: h.lat.parse().ok()?,
                            lon: h.lon.parse().ok()?,
                        })
                    })
                    .collect()
            })
            .map_err(|e| e.to_string());
            let _ = tx.send(ApiReply::PlacesFound(result)).await;
        });
    }

    pub fn locate(&self) {
        let tx = self.tx.clone();
        web::locate(move |result| {
            let _ = tx.try_send(ApiReply::Located(result));
        });
    }

    // --- presence ---------------------------------------------------------------------

    /// Tells the others which box is open here.
    pub fn set_presence(&self, box_id: Option<Uuid>) {
        self.spawn(
            "PUT",
            "/api/presence".into(),
            json(&PresenceRequest { box_id }),
            Auth::Required,
            ApiReply::Presence,
        );
    }

    // --- images -----------------------------------------------------------------------

    /// Opens the file picker; the chosen image is uploaded and reported as
    /// [`ApiReply::ImageUploaded`] (carrying `caption` for the follow-up item creation).
    pub fn pick_and_upload_image(&self, box_id: Uuid, caption: String) -> Result<(), String> {
        let api = self.clone();
        web::pick_image_file(move |file| api.upload_image(box_id, file, caption))
    }

    /// Uploads `file` (picked or dropped), reported as [`ApiReply::UploadStarted`] then
    /// [`ApiReply::ImageUploaded`].
    pub fn upload_image(&self, box_id: Uuid, file: web_sys::File, caption: String) {
        let tx = self.tx.clone();
            spawn_local(async move {
                let _ = tx.send(ApiReply::UploadStarted { box_id }).await;
                let result = match web::image_form(&file).await {
                    Ok(form) => {
                        send_json::<ImageInfo>("POST", "/api/images", Body::Form(form)).await
                    }
                    Err(e) => Err(e),
                };
                let expired = matches!(&result, Err(e) if e.is_unauthorized());
                let _ = tx
                    .send(ApiReply::ImageUploaded {
                        box_id,
                        caption,
                        result,
                    })
                    .await;
                if expired {
                    let _ = tx.send(ApiReply::SessionExpired).await;
                }
            });
    }

    /// Downloads and decodes an image (relative same-origin `url`, cookie sent automatically).
    pub fn load_image(&self, image_id: Uuid, url: String) {
        let tx = self.tx.clone();
        spawn_local(async move {
            let result = async {
                let response = web::fetch("GET", &url, Body::Empty).await?;
                let blob = web::response_blob(&response).await?;
                web::decode_image(blob).await
            }
            .await;
            let _ = tx.send(ApiReply::ImageLoaded { image_id, result }).await;
        });
    }

    // --- connections ------------------------------------------------------------------

    pub fn load_connections(&self) {
        self.spawn(
            "GET",
            "/api/connections".into(),
            Body::Empty,
            Auth::Required,
            ApiReply::Connections,
        );
    }

    pub fn connect(&self, find_name: String) {
        self.spawn(
            "POST",
            "/api/connections".into(),
            json(&ConnectRequest { find_name }),
            Auth::Required,
            ApiReply::ConnectionRequested,
        );
    }

    pub fn accept_connection(&self, id: Uuid) {
        self.spawn(
            "POST",
            format!("/api/connections/{id}/accept"),
            Body::Empty,
            Auth::Required,
            ApiReply::ConnectionAccepted,
        );
    }

    pub fn remove_connection(&self, id: Uuid) {
        self.spawn(
            "DELETE",
            format!("/api/connections/{id}"),
            Body::Empty,
            Auth::Required,
            move |result| ApiReply::ConnectionRemoved { id, result },
        );
    }
}

/// Convenience to keep UI code short: `UpdateItemRequest` builders.
pub fn note_update(title: String, body: String) -> UpdateItemRequest {
    UpdateItemRequest {
        title: Some(title),
        body: Some(body),
        ..default()
    }
}

pub fn caption_update(caption: String) -> UpdateItemRequest {
    UpdateItemRequest {
        caption: Some(caption),
        ..default()
    }
}

