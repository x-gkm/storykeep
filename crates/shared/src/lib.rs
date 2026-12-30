//! Wire types shared by the storykeep server and the Bevy web client.
//!
//! This crate is the API contract. Every request/response body that crosses
//! the HTTP boundary is defined here so both sides agree on the format.
//! It must stay wasm-compatible: no I/O, no tokio, no sqlx.
//!
//! See `docs/api.md` for the route table.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Name of the HttpOnly session cookie set by the server.
pub const SESSION_COOKIE: &str = "sk_session";

/// Every API route lives under this prefix.
pub const API_PREFIX: &str = "/api";

/// Max accepted image upload size in bytes (10 MiB).
pub const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;

/// How much one user's images may take up in all (100 MiB). Deleted ones count until they
/// are deleted for good.
pub const MAX_USER_IMAGE_BYTES: u64 = 100 * 1024 * 1024;

/// Image content types the server accepts.
pub const ALLOWED_IMAGE_TYPES: &[&str] = &["image/png", "image/jpeg", "image/webp", "image/gif"];

pub mod limits {
    pub const USERNAME_MIN: usize = 3;
    pub const USERNAME_MAX: usize = 32;
    pub const PASSWORD_MIN: usize = 8;
    pub const PASSWORD_MAX: usize = 256;
    pub const DISPLAY_NAME_MAX: usize = 64;
    pub const FIND_NAME_MIN: usize = 3;
    pub const FIND_NAME_MAX: usize = 64;
    pub const BOX_NAME_MAX: usize = 80;
    /// People a box can be shared with (its owner not counted).
    pub const BOX_PEOPLE_MAX: usize = 10;
    pub const NOTE_TITLE_MAX: usize = 120;
    pub const NOTE_BODY_MAX: usize = 20_000;
    pub const CAPTION_MAX: usize = 500;
    pub const COMMENT_MAX: usize = 500;
    /// Comments one item can have.
    pub const COMMENTS_PER_ITEM: usize = 200;
    /// How long a deleted box or item can still be put back.
    pub const TRASH_DAYS: u32 = 30;
    /// Longest a time capsule or a letter can be sealed for.
    pub const SEAL_MAX_YEARS: u32 = 100;
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// JSON body of every non-2xx response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// 400
    BadRequest,
    /// 401: no or expired session.
    Unauthorized,
    /// 403
    Forbidden,
    /// 404
    NotFound,
    /// 409: e.g. username / find name already taken.
    Conflict,
    /// 413
    PayloadTooLarge,
    /// 415
    UnsupportedMediaType,
    /// 429: `Retry-After` says for how many seconds.
    TooManyRequests,
    /// 500
    Internal,
}

// ---------------------------------------------------------------------------
// Auth & users
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterRequest {
    pub username: String,
    pub password: String,
    pub display_name: String,
    /// The preshared name other people type to find this user.
    pub find_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

/// The logged-in user, as returned by register/login/`GET /api/me`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Me {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub find_name: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateMeRequest {
    pub display_name: Option<String>,
    pub find_name: Option<String>,
}

/// What other users can see about a user. Never includes username (the login name).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PublicUser {
    pub id: Uuid,
    pub display_name: String,
}

// ---------------------------------------------------------------------------
// Connections ("friends", found via find_name)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectRequest {
    /// Exact (case-insensitive) find_name of the other user.
    pub find_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionStatus {
    /// Requested, waiting for the other side to accept.
    Pending,
    Accepted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Connection {
    pub id: Uuid,
    /// The *other* user, from the caller's point of view.
    pub user: PublicUser,
    pub status: ConnectionStatus,
    /// True if the caller sent the request (so they can't accept it themselves).
    pub outgoing: bool,
    pub created_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// Memory boxes
// ---------------------------------------------------------------------------

/// Finite and within `lo..=hi`.
fn in_range(v: f32, lo: f32, hi: f32) -> bool {
    v.is_finite() && v >= lo && v <= hi
}

/// What a memory box looks like: each style is a metal box model (`<as_str>.glb`) with a
/// hinged lid. See [`BoxStyle::dims`] for its measurements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoxStyle {
    /// Rectangular tin with a flat lid.
    #[default]
    Classic,
    /// Rectangular chest with a rounded (barrel) lid.
    Chest,
    /// Rectangular box with a sloped, peaked lid.
    Peaked,
}

impl BoxStyle {
    pub const ALL: [BoxStyle; 3] = [BoxStyle::Classic, BoxStyle::Chest, BoxStyle::Peaked];

    pub fn as_str(self) -> &'static str {
        match self {
            BoxStyle::Classic => "classic",
            BoxStyle::Chest => "chest",
            BoxStyle::Peaked => "peaked",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.as_str() == s)
    }

    /// Human-readable name.
    pub fn label(self) -> &'static str {
        match self {
            BoxStyle::Classic => "Classic",
            BoxStyle::Chest => "Chest",
            BoxStyle::Peaked => "Peaked",
        }
    }

    /// Outer measurements of the model.
    pub fn dims(self) -> BoxDims {
        let lid_height = match self {
            BoxStyle::Classic => 0.12,
            BoxStyle::Chest => 0.28,
            BoxStyle::Peaked => 0.2,
        };
        BoxDims {
            width: BoxDims::WIDTH,
            height: BoxDims::HEIGHT,
            depth: BoxDims::DEPTH,
            lid_height,
        }
    }
}

/// Measurements of a box model, in metres. The model's origin is the middle of its
/// footprint on the floor; the lid is hinged along the top back edge (−Z).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxDims {
    /// Along X.
    pub width: f32,
    /// Height of the base along Y (the lid sits on top).
    pub height: f32,
    /// Along Z.
    pub depth: f32,
    pub lid_height: f32,
}

impl BoxDims {
    /// Base measurements.
    pub const WIDTH: f32 = 1.0;
    pub const HEIGHT: f32 = 0.36;
    pub const DEPTH: f32 = 0.7;
    /// Wall and floor thickness.
    pub const WALL: f32 = 0.035;
    /// How far the lid overhangs the base.
    pub const OVERHANG: f32 = 0.012;
}

/// sRGB color with components in 0.0..=1.0.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const WHITE: Rgba = Rgba::rgb(1.0, 1.0, 1.0);
    pub const BLACK: Rgba = Rgba::rgb(0.0, 0.0, 0.0);

    pub const fn rgb(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    fn is_valid(&self) -> bool {
        [self.r, self.g, self.b, self.a]
            .iter()
            .all(|c| c.is_finite() && (0.0..=1.0).contains(c))
    }
}

/// Visual/material customization of a box. Maps onto Bevy's `StandardMaterial`
/// (always opaque: `base_color.a` is ignored). Stored server-side as JSONB.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub base_color: Rgba,
    /// 0.0 (dielectric) ..= 1.0 (metal)
    pub metallic: f32,
    /// 0.089 ..= 1.0 (perceptual roughness)
    pub roughness: f32,
    /// 0.0 ..= 1.0, specular intensity for non-metals
    pub reflectance: f32,
    /// 0.0 ..= 1.0
    pub clearcoat: f32,
    pub emissive: Rgba,
    /// 0.0 ..= 50.0, multiplier applied to `emissive`
    pub emissive_strength: f32,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            base_color: Rgba::rgb(0.80, 0.55, 0.35),
            metallic: 0.0,
            roughness: 0.5,
            reflectance: 0.5,
            clearcoat: 0.0,
            emissive: Rgba::BLACK,
            emissive_strength: 0.0,
        }
    }
}

impl Appearance {
    /// Returns the first problem found, if any. Server rejects invalid input with 400.
    pub fn validate(&self) -> Result<(), &'static str> {
        if !self.base_color.is_valid() || !self.emissive.is_valid() {
            return Err("colors must be in 0..=1");
        }
        if !in_range(self.metallic, 0.0, 1.0) {
            return Err("metallic must be in 0..=1");
        }
        if !in_range(self.roughness, 0.089, 1.0) {
            return Err("roughness must be in 0.089..=1");
        }
        if !in_range(self.reflectance, 0.0, 1.0) {
            return Err("reflectance must be in 0..=1");
        }
        if !in_range(self.clearcoat, 0.0, 1.0) {
            return Err("clearcoat must be in 0..=1");
        }
        if !in_range(self.emissive_strength, 0.0, 50.0) {
            return Err("emissive_strength must be in 0..=50");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoxRole {
    /// Everything, and only they can share or delete the box.
    Owner,
    /// Shared with the caller: can also rename and restyle the box, and edit or delete
    /// anybody's items.
    Editor,
    /// Shared with the caller: can add items, edit or delete their own, and move any item.
    Contributor,
    /// Shared with the caller: can only look.
    Viewer,
}

impl BoxRole {
    /// The roles a box can be shared with, from least to most allowed.
    pub const SHARED: [BoxRole; 3] = [BoxRole::Viewer, BoxRole::Contributor, BoxRole::Editor];

    pub fn as_str(self) -> &'static str {
        match self {
            BoxRole::Owner => "owner",
            BoxRole::Editor => "editor",
            BoxRole::Contributor => "contributor",
            BoxRole::Viewer => "viewer",
        }
    }

    /// One of [`BoxRole::SHARED`] by name.
    pub fn parse_shared(s: &str) -> Option<Self> {
        Self::SHARED.into_iter().find(|r| r.as_str() == s)
    }

    /// Human-readable name.
    pub fn label(self) -> &'static str {
        match self {
            BoxRole::Owner => "Owner",
            BoxRole::Editor => "Can edit",
            BoxRole::Contributor => "Can add",
            BoxRole::Viewer => "Can look",
        }
    }

    /// May add items and move any of them.
    pub fn can_add(self) -> bool {
        self != BoxRole::Viewer
    }

    /// May rename and restyle the box, and edit or delete anybody's items.
    pub fn can_edit(self) -> bool {
        matches!(self, BoxRole::Owner | BoxRole::Editor)
    }

    /// May edit or delete an item, their own (`mine`) or somebody else's.
    pub fn can_edit_item(self, mine: bool) -> bool {
        self.can_edit() || (mine && self.can_add())
    }
}

/// Where a box stands on one user's tabletop. Every user arranges their own table, so
/// this is per user (owner and viewers alike), not part of the shared box.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BoxPlacement {
    /// Position on the table (metres, ±[`BoxPlacement::MAX_OFFSET`]).
    pub x: f32,
    pub z: f32,
    /// Turn around the vertical axis, radians (counter-clockwise seen from above).
    pub rotation: f32,
}

impl BoxPlacement {
    /// How far from the middle of the table a box may stand, per axis.
    pub const MAX_OFFSET: f32 = 50.0;

    pub fn validate(&self) -> Result<(), &'static str> {
        let max = Self::MAX_OFFSET;
        if !in_range(self.x, -max, max) || !in_range(self.z, -max, max) {
            return Err("placement x and z must be in -50..=50");
        }
        if !in_range(self.rotation, -10.0, 10.0) {
            return Err("placement rotation must be in -10..=10 radians");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryBox {
    pub id: Uuid,
    pub owner: PublicUser,
    pub name: String,
    pub style: BoxStyle,
    pub appearance: Appearance,
    /// The caller's role for this box.
    pub role: BoxRole,
    pub item_count: i64,
    /// Where the caller put the box on their table; `None`: laid out automatically.
    #[serde(default)]
    pub placement: Option<BoxPlacement>,
    /// Items on top of the lid ([`ItemSurface::LidTop`]), oldest first: they show on
    /// the table whether or not the box is open.
    #[serde(default)]
    pub on_lid: Vec<BoxItem>,
    /// Set if the box is, or was, a time capsule.
    #[serde(default)]
    pub seal: Option<Seal>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl MemoryBox {
    /// A time capsule still shut: nobody sees what is inside or changes it.
    pub fn is_sealed(&self) -> bool {
        self.seal.is_some_and(|s| s.is_shut())
    }
}

/// Something shut until a moment chosen when sealing it: a box (a time capsule) or a note
/// (a letter). Until it is opened the server gives its contents to nobody, its owner and
/// author included. It can't be opened early, and once opened never be sealed again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seal {
    /// From then on it can be opened.
    pub opens_at: DateTime<Utc>,
    pub opened_at: Option<DateTime<Utc>>,
}

impl Seal {
    pub fn is_shut(&self) -> bool {
        self.opened_at.is_none()
    }
}

/// `POST /api/boxes/{id}/seal`: makes the box a time capsule. Owner only, once.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealRequest {
    pub opens_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateBoxRequest {
    pub name: String,
    #[serde(default)]
    pub style: BoxStyle,
    #[serde(default)]
    pub appearance: Appearance,
}

/// Owner or editor. Absent fields are left unchanged: send only what was changed, so two
/// people changing different things don't undo each other.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateBoxRequest {
    pub name: Option<String>,
    pub style: Option<BoxStyle>,
    pub appearance: Option<Appearance>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoxDetail {
    #[serde(flatten)]
    pub memory_box: MemoryBox,
    /// Oldest first.
    pub items: Vec<BoxItem>,
    /// Users (other than the owner) the box is shared with. Only filled for the owner.
    pub shared_with: Vec<BoxShare>,
}

/// Somebody a box is shared with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoxShare {
    pub user: PublicUser,
    /// One of [`BoxRole::SHARED`].
    pub role: BoxRole,
}

/// `PUT /api/boxes/{id}/shares/{user_id}`: shares the box, or changes what they may do.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShareRequest {
    /// One of [`BoxRole::SHARED`].
    pub role: BoxRole,
}

// ---------------------------------------------------------------------------
// Box items (notes and images)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ItemContent {
    Note {
        title: String,
        body: String,
    },
    Image {
        image: ImageInfo,
        caption: String,
    },
    /// A point on the map (degrees, WGS 84).
    Place {
        name: String,
        lat: f64,
        lon: f64,
    },
}

/// The face of a box an item lies or hangs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemSurface {
    /// The bottom of the inside.
    #[default]
    Floor,
    /// Inside of the back wall (the hinge side, −Z).
    Back,
    /// Inside of the front wall (+Z).
    Front,
    /// Inside of the left wall (−X).
    Left,
    /// Inside of the right wall (+X).
    Right,
    /// Underside of the lid: the top of the inside, facing you when the box is open.
    LidInside,
    /// Outside top of the lid.
    LidTop,
}

impl ItemSurface {
    pub const ALL: [ItemSurface; 7] = [
        ItemSurface::Floor,
        ItemSurface::Back,
        ItemSurface::Front,
        ItemSurface::Left,
        ItemSurface::Right,
        ItemSurface::LidInside,
        ItemSurface::LidTop,
    ];

    /// Human-readable name.
    pub fn label(self) -> &'static str {
        match self {
            ItemSurface::Floor => "Bottom",
            ItemSurface::Back => "Back wall",
            ItemSurface::Front => "Front wall",
            ItemSurface::Left => "Left wall",
            ItemSurface::Right => "Right wall",
            ItemSurface::LidInside => "Inside the lid",
            ItemSurface::LidTop => "On the lid",
        }
    }
}

/// Where an item lies in (or on) its box. Anyone but a viewer may move items.
///
/// `x` / `y` are fractions of the usable rectangle of `surface` (−0.5 ..= 0.5), so they
/// survive resizing the box. Looking at the surface (from inside the box for walls and
/// the lid's underside, from above for the floor and the lid's top) `x` runs left to
/// right and `y` top to bottom; on the floor that is back to front.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ItemTransform {
    /// Across the surface (−0.5 left ..= 0.5 right).
    pub x: f32,
    /// Down the surface (−0.5 top/back ..= 0.5 bottom/front).
    pub y: f32,
    /// Rotation around the vertical axis, radians (counter-clockwise seen from above).
    pub rotation: f32,
    /// Size relative to the item's default size, 0.3 ..= 3.
    pub scale: f32,
    /// Stacking order: higher lies on top.
    pub layer: u32,
    /// Absent in items placed before walls and lids could hold things: the floor.
    #[serde(default)]
    pub surface: ItemSurface,
}

impl Default for ItemTransform {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            rotation: 0.0,
            scale: 1.0,
            layer: 0,
            surface: ItemSurface::Floor,
        }
    }
}

impl ItemTransform {
    pub const MAX_LAYER: u32 = 1_000_000;

    pub fn validate(&self) -> Result<(), &'static str> {
        if !in_range(self.x, -0.5, 0.5) || !in_range(self.y, -0.5, 0.5) {
            return Err("transform x and y must be in -0.5..=0.5");
        }
        if !in_range(self.rotation, -10.0, 10.0) {
            return Err("transform rotation must be in -10..=10 radians");
        }
        if !in_range(self.scale, 0.3, 3.0) {
            return Err("transform scale must be in 0.3..=3");
        }
        if self.layer > Self::MAX_LAYER {
            return Err("transform layer is too large");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoxItem {
    pub id: Uuid,
    pub box_id: Uuid,
    pub author: PublicUser,
    pub content: ItemContent,
    /// `None` until someone places it; clients lay such items out automatically.
    pub transform: Option<ItemTransform>,
    /// Who gave it a heart, first one first.
    #[serde(default)]
    pub hearts: Vec<PublicUser>,
    /// Oldest first.
    #[serde(default)]
    pub comments: Vec<ItemComment>,
    /// Set for a sealed letter, opened or not. While shut its `body` comes empty.
    #[serde(default)]
    pub seal: Option<Seal>,
    pub created_at: DateTime<Utc>,
    /// When its text last changed (not when it was moved, hearted or commented on).
    pub updated_at: DateTime<Utc>,
}

impl BoxItem {
    /// A letter still sealed.
    pub fn is_sealed(&self) -> bool {
        self.seal.is_some_and(|s| s.is_shut())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemComment {
    pub id: Uuid,
    pub author: PublicUser,
    pub body: String,
    pub created_at: DateTime<Utc>,
}

/// `POST …/items/{id}/comments`: anyone in the box but a viewer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommentRequest {
    pub body: String,
}

/// A deleted item that can still be put back (`GET /api/boxes/{id}/trash`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrashedItem {
    pub item: BoxItem,
    pub deleted_at: DateTime<Utc>,
}

/// A deleted item and the box it can be put back into (`GET /api/trash/items`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrashedFrom {
    pub box_id: Uuid,
    pub box_name: String,
    #[serde(flatten)]
    pub gone: TrashedItem,
}

/// `GET /api/images/usage`: how much my images take up, and may.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageUsage {
    pub used: u64,
    pub limit: u64,
}

/// A deleted box of mine that can still be put back (`GET /api/trash`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrashedBox {
    pub id: Uuid,
    pub name: String,
    pub item_count: i64,
    pub deleted_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CreateItemRequest {
    Note {
        title: String,
        body: String,
        #[serde(default)]
        transform: Option<ItemTransform>,
        /// Seals it as a letter nobody can read until then.
        #[serde(default)]
        opens_at: Option<DateTime<Utc>>,
    },
    Place {
        name: String,
        lat: f64,
        lon: f64,
        #[serde(default)]
        transform: Option<ItemTransform>,
    },
    /// `image_id` must come from a prior `POST /api/images` by the same user.
    Image {
        image_id: Uuid,
        #[serde(default)]
        caption: String,
        #[serde(default)]
        transform: Option<ItemTransform>,
    },
}

/// Author, box owner or editor. Fields that don't apply to the item kind are ignored.
/// Moving an item is `PUT …/items/{id}/transform` instead, open to all but viewers.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateItemRequest {
    /// Of a note, or the name of a place.
    pub title: Option<String>,
    pub body: Option<String>,
    pub caption: Option<String>,
    /// The `updated_at` of the version that was edited. If somebody changed the item
    /// since, the answer is 409 instead of overwriting their text. Absent: overwrite.
    #[serde(default)]
    pub base_updated_at: Option<DateTime<Utc>>,
}

// ---------------------------------------------------------------------------
// Live updates (`GET /api/events/socket`, a WebSocket)
// ---------------------------------------------------------------------------

/// Path of the WebSocket that pushes [`ServerEvent`]s.
pub const EVENTS_PATH: &str = "/api/events/socket";

/// Request header naming the client's event socket ([`ServerEvent::Hello`]). A change
/// made by a request carrying it is not echoed back to that socket: the client already
/// has the answer.
pub const CLIENT_ID_HEADER: &str = "x-storykeep-client";

/// `POST /api/events/ticket`: opens one event socket, `GET /api/events/socket?ticket=…`,
/// within a few seconds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventTicket {
    pub ticket: String,
}

/// `POST /api/me/password`. Signs the user out everywhere else.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangePasswordRequest {
    pub current: String,
    pub new: String,
}

/// `DELETE /api/me`: the account and everything of it, for good.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteAccountRequest {
    pub password: String,
}

/// `PUT /api/presence`: the box open in this tab, if any (the tab is the event socket
/// named by [`CLIENT_ID_HEADER`]; closing it takes the user out of the box).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresenceRequest {
    pub box_id: Option<Uuid>,
}

/// Who has a box open right now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoxPresence {
    pub box_id: Uuid,
    /// Grows with every change: answers and events can overtake each other, and the
    /// highest one is right. Starts over with the server (and so with the socket).
    pub version: u64,
    pub users: Vec<PublicUser>,
}

/// Something changed for the user: pushed as JSON text frames over the event socket.
///
/// Events carry what is the same for every viewer; whatever is per user (a box's role
/// and placement, the other side of a connection) is fetched again instead.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    /// First frame on a new socket: its id, for [`CLIENT_ID_HEADER`].
    Hello {
        client_id: Uuid,
    },
    /// Connection requests or friends changed: `GET /api/connections` again.
    Connections,
    /// Boxes came onto or left my table, or moved on it: `GET /api/boxes` again.
    Boxes,
    /// A box's shares changed: `GET /api/boxes/{id}` again if it is open.
    BoxShares {
        box_id: Uuid,
    },
    /// A box was renamed, restyled, sealed or opened. Only its own fields count (name,
    /// style, appearance, seal, `updated_at`): role, placement, `on_lid` and `item_count` are mine.
    BoxUpdated {
        memory_box: MemoryBox,
    },
    ItemCreated {
        item: BoxItem,
    },
    /// Edited, moved, hearted or commented on.
    ItemUpdated {
        item: BoxItem,
    },
    ItemDeleted {
        box_id: Uuid,
        item_id: Uuid,
    },
    /// Somebody opened or shut a box: everybody who has it open now.
    Presence(BoxPresence),
}

// ---------------------------------------------------------------------------
// Images
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageInfo {
    pub id: Uuid,
    pub content_type: String,
    pub size_bytes: i64,
    pub width: Option<i32>,
    pub height: Option<i32>,
    /// Relative URL that serves the bytes, e.g. `/api/images/{id}`.
    pub url: String,
}

impl ImageInfo {
    pub fn url_for(id: Uuid) -> String {
        format!("{API_PREFIX}/images/{id}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_content_is_tagged() {
        let note = ItemContent::Note {
            title: "t".into(),
            body: "b".into(),
        };
        let v = serde_json::to_value(&note).unwrap();
        assert_eq!(v["kind"], "note");
    }

    #[test]
    fn default_appearance_is_valid() {
        Appearance::default().validate().unwrap();
    }

    #[test]
    fn transform_without_surface_lies_on_the_floor() {
        let t: ItemTransform = serde_json::from_value(serde_json::json!(
            {"x": 0.1, "y": -0.2, "rotation": 0.0, "scale": 1.0, "layer": 3}
        ))
        .unwrap();
        assert_eq!(t.surface, ItemSurface::Floor);
        let v = serde_json::to_value(ItemTransform {
            surface: ItemSurface::LidInside,
            ..t
        })
        .unwrap();
        assert_eq!(v["surface"], "lid_inside");
    }

    #[test]
    fn share_roles() {
        for r in BoxRole::SHARED {
            assert_eq!(BoxRole::parse_shared(r.as_str()), Some(r));
            assert_eq!(serde_json::to_value(r).unwrap(), r.as_str());
        }
        assert_eq!(BoxRole::parse_shared("owner"), None);
        let may = |r: BoxRole| (r.can_add(), r.can_edit_item(true), r.can_edit_item(false));
        assert_eq!(may(BoxRole::Viewer), (false, false, false));
        assert_eq!(may(BoxRole::Contributor), (true, true, false));
        assert_eq!(may(BoxRole::Editor), (true, true, true));
        assert_eq!(may(BoxRole::Owner), (true, true, true));
    }

    #[test]
    fn placement_validation() {
        let ok = BoxPlacement {
            x: 1.0,
            z: -2.0,
            rotation: 0.5,
        };
        ok.validate().unwrap();
        assert!(BoxPlacement { x: 99.0, ..ok }.validate().is_err());
        assert!(
            BoxPlacement {
                rotation: f32::NAN,
                ..ok
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn style_roundtrip() {
        for s in BoxStyle::ALL {
            assert_eq!(BoxStyle::parse(s.as_str()), Some(s));
            assert_eq!(serde_json::to_value(s).unwrap(), s.as_str());
        }
    }
}
