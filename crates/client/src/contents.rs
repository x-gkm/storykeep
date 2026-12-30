//! What's inside an opened box, in 3D: notes as ruled index cards and photos as
//! polaroids, lying on the floor of the box, pinned to its walls or to the lid (inside
//! or on top; see `surfaces.rs`). They can be rearranged by anyone who has the box: drag
//! a card to move it (onto another face too), drag the brass knob at its corner to turn
//! and resize it. Positions are saved per item ([`ItemTransform`]) when you let go.

use std::collections::HashMap;
use std::f32::consts::PI;
use std::hash::{Hash, Hasher};

use bevy::asset::RenderAssetUsages;
use bevy::math::Affine3A;
use bevy::picking::events::{PointerClick, PointerOut, PointerOver, PointerPress};
use bevy::picking::pointer::PointerButton;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use storykeep_shared::{BoxDims, BoxItem, ItemContent, ItemSurface, ItemTransform, MemoryBox};
use uuid::Uuid;

use crate::lang::tf;
use crate::map;
use crate::api::Api;
use crate::boxes::{BoxBody, BoxEntities, BoxRoot, approach};
use crate::camera::{CameraControl, CameraInput, OrbitCamera};
use crate::images::{ImageCache, Source};
use crate::model::interior;
use crate::state::{AppState, OpenBox, Room, Selection, Toasts};
use crate::surfaces::Face;
use crate::ui::UiPointer;
use crate::web;

/// Move an item inside its box (saved right away). Sent by the box card's buttons.
#[derive(Message, Debug, Clone, Copy)]
pub struct PlaceItem {
    pub box_id: Uuid,
    pub item_id: Uuid,
    pub transform: ItemTransform,
}

/// The item picked up (selected) in the open box, and the one under the pointer.
#[derive(Resource, Default)]
pub struct ItemFocus {
    pub selected: Option<Uuid>,
    pub hovered: Option<Uuid>,
    /// Picked up from the lid of a shut box: (box, item), taken in hand as soon as the
    /// box's contents have arrived.
    pending: Option<(Uuid, Uuid)>,
}

/// The open box whose lid is down because the item in hand is on top of it: the lid's
/// top only faces you while it is shut.
#[derive(Resource, Default)]
pub struct LidDown(pub Option<Uuid>);

/// The selected box whose lid was shut by clicking it (it stays selected, so its card
/// stays up), to see what lies on top; what is added meanwhile goes on top too. Clicking
/// it again, taking something inside or selecting another box opens it again.
#[derive(Resource, Default)]
pub struct ShutLid(pub Option<Uuid>);

pub struct ContentsPlugin;

impl Plugin for ContentsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Cards>()
            .init_resource::<NoteTextures>()
            .init_resource::<ItemFocus>()
            .init_resource::<LidDown>()
            .init_resource::<ShutLid>()
            .init_resource::<Grab>()
            .add_message::<PlaceItem>()
            .add_systems(
                Update,
                (
                    place_items,
                    grab_selected,
                    drag_held,
                    release_grab,
                    sync_lid_items,
                    sync_cards,
                    update_lid_down,
                    pose_cards,
                )
                    .chain()
                    // Grabbing an item must win over panning the camera.
                    .before(CameraInput)
                    .run_if(in_state(AppState::Room)),
            )
            .add_systems(OnExit(AppState::Room), reset);
    }
}

#[derive(Component)]
struct ItemCard {
    box_id: Uuid,
    item_id: Uuid,
    /// Outer size of the card at `scale == 1`.
    size: Vec2,
    /// What the card shows; a change respawns it.
    key: u64,
    /// The box still contains it (otherwise it waits for the lid to close).
    current: bool,
    /// The face it is on, and its last pose on that face (kept while the card fades
    /// out, so cards on the lid go down with it).
    surface: ItemSurface,
    on_face: Transform,
    /// How far along its face it reaches from the middle (see [`Face::at`]).
    extent: f32,
    hover: f32,
    appear: f32,
    outline: Entity,
    knob: Entity,
    /// The meshes the pointer finds (only on cards in the open box: elsewhere it goes
    /// through to the box beneath).
    sheets: [Entity; 2],
}

/// The brass knob at a selected card's corner.
#[derive(Component)]
struct Knob;

/// item id → card entity.
#[derive(Resource, Default)]
struct Cards(HashMap<Uuid, Entity>);

/// Rendered note textures: item id → (content hash, image).
#[derive(Resource, Default)]
struct NoteTextures(HashMap<Uuid, (u64, Handle<Image>)>);

/// An item being moved / turned with the pointer.
#[derive(Resource, Default)]
pub struct Grab {
    active: Option<GrabState>,
}

impl Grab {
    /// The item in hand, if any: where it is is up to the pointer, not to anybody else.
    pub fn held(&self) -> Option<Uuid> {
        self.active.as_ref().map(|g| g.item_id)
    }
}

struct GrabState {
    box_id: Uuid,
    item_id: Uuid,
    /// The card's size at scale 1 (to keep it inside the box).
    size: Option<Vec2>,
    /// The face it is on now (moving it can carry it to another).
    surface: ItemSurface,
    mode: GrabMode,
    start: ItemTransform,
    moved: bool,
}

enum GrabMode {
    /// Card center minus the grabbed point (face-local x, z).
    Move { offset: Vec2 },
    /// The knob: vector from the card center to the grabbed point at the start.
    Turn { center: Vec2, from: Vec2 },
}

fn reset(
    mut cards: ResMut<Cards>,
    mut notes: ResMut<NoteTextures>,
    mut focus: ResMut<ItemFocus>,
    mut grab: ResMut<Grab>,
    mut shut: ResMut<ShutLid>,
) {
    // Entities are despawned by `DespawnOnExit`.
    cards.0.clear();
    notes.0.clear();
    *focus = ItemFocus::default();
    shut.0 = None;
    grab.active = None;
}

fn hash_of(value: impl Hash) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

// ---------------------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------------------

/// Long side of a card at scale 1, as a fraction of the usable floor width.
const CARD_FRACTION: f32 = 0.36;

/// Where items without a saved transform lie: a loose grid.
fn auto_transform(index: usize, count: usize, area: Vec2, size: Vec2, id: Uuid) -> ItemTransform {
    let cols = ((count as f32 * area.x / area.y).sqrt().ceil() as usize).clamp(1, count.max(1));
    let rows = count.div_ceil(cols).max(1);
    let (col, row) = (index % cols, index / cols);
    let cell = Vec2::new(1.0 / cols as f32, 1.0 / rows as f32);
    let jitter = hash_of(id);
    let spin = ((jitter % 1000) as f32 / 1000.0 - 0.5) * 0.25;
    let fit = (cell * area * 0.92 / size).min_element().min(1.0);
    ItemTransform {
        x: -0.5 + (col as f32 + 0.5) * cell.x,
        y: -0.5 + (row as f32 + 0.5) * cell.y,
        rotation: spin,
        scale: fit.clamp(0.3, 1.0),
        layer: 0,
        surface: ItemSurface::Floor,
    }
}

/// Each item's transform (saved or automatic) and its stacking rank (0 = bottom).
fn resolve(
    items: &[BoxItem],
    area: Vec2,
    sizes: &HashMap<Uuid, Vec2>,
) -> HashMap<Uuid, (ItemTransform, usize)> {
    let count = items.len();
    let mut resolved: Vec<(Uuid, ItemTransform, chrono::DateTime<chrono::Utc>)> = items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let size = sizes.get(&item.id).copied().unwrap_or(Vec2::splat(0.2));
            let t = item
                .transform
                .unwrap_or_else(|| auto_transform(i, count, area, size, item.id));
            (item.id, t, item.created_at)
        })
        .collect();
    resolved.sort_by(|a, b| a.1.layer.cmp(&b.1.layer).then(a.2.cmp(&b.2)));
    resolved
        .into_iter()
        .enumerate()
        .map(|(rank, (id, t, _))| (id, (t, rank)))
        .collect()
}

/// The open box and its items, if it is (still) the selected one.
fn shown<'a>(
    open: &'a OpenBox,
    selection: &Selection,
    room: &'a Room,
) -> Option<(&'a MemoryBox, &'a [BoxItem])> {
    let detail = open
        .detail
        .as_ref()
        .filter(|d| selection.selected == Some(d.memory_box.id))?;
    Some((room.get(detail.memory_box.id)?, detail.items.as_slice()))
}

// ---------------------------------------------------------------------------------------
// Cards
// ---------------------------------------------------------------------------------------

/// What a card looks like, before it is placed.
enum Look {
    Note {
        texture: Option<Handle<Image>>,
    },
    /// `texture` is `None` while the photo is still loading.
    Photo {
        texture: Option<Handle<Image>>,
        aspect: f32,
    },
}

impl Look {
    /// Outer width / depth of the whole card.
    fn aspect(&self) -> f32 {
        match self {
            Look::Note { .. } => {
                let (w, h) = web::NOTE_TEXTURE;
                w as f32 / h as f32
            }
            Look::Photo { aspect, .. } => {
                let k = polaroid_border(*aspect);
                (aspect + 2.0 * k) / (1.0 + 3.6 * k)
            }
        }
    }
}

/// Polaroid side border, in units of the photo's height.
fn polaroid_border(aspect: f32) -> f32 {
    0.06 * aspect.min(1.0)
}

fn card_size(face: &Look, area: Vec2) -> Vec2 {
    let long = area.x * CARD_FRACTION;
    let aspect = face.aspect();
    if aspect >= 1.0 {
        Vec2::new(long, long / aspect)
    } else {
        Vec2::new(long * aspect, long)
    }
}

fn sync_cards(
    mut commands: Commands,
    open: Res<OpenBox>,
    selection: Res<Selection>,
    room: Res<Room>,
    mut images: ResMut<ImageCache>,
    mut cards: ResMut<Cards>,
    mut notes: ResMut<NoteTextures>,
    mut image_assets: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut existing: Query<&mut ItemCard>,
    mut toasts: ResMut<Toasts>,
    mut focus: ResMut<ItemFocus>,
) {
    if !open.is_changed() && !images.is_changed() && !selection.is_changed() && !room.is_changed() {
        return;
    }
    let open_box = shown(&open, &selection, &room);
    match open_box {
        Some((b, items)) => {
            if let Some((box_id, item)) = focus.pending
                && box_id == b.id
            {
                focus.pending = None;
                if items.iter().any(|i| i.id == item) {
                    focus.selected = Some(item);
                }
            }
            if focus
                .selected
                .is_some_and(|id| !items.iter().any(|i| i.id == id))
            {
                focus.selected = None;
            }
        }
        None => {
            // A pick from a shut lid waits while its box opens.
            let pending = focus
                .pending
                .filter(|(box_id, _)| selection.selected == Some(*box_id));
            if focus.selected.is_some() || focus.hovered.is_some() || focus.pending != pending {
                *focus = ItemFocus {
                    pending,
                    ..default()
                };
            }
        }
    }
    let open_id = open_box.map(|(b, _)| b.id);
    let showing = on_show(&open, &selection, &room);
    let present: HashMap<Uuid, Uuid> = showing
        .iter()
        .flat_map(|(b, items)| items.iter().map(|i| (i.id, b.id)))
        .collect();

    // Cards of items deleted from the open box go now; cards no longer shown otherwise
    // (the contents of a box being shut) linger until their lid has closed.
    cards.0.retain(|item_id, e| {
        let keep = existing
            .get(*e)
            .is_ok_and(|c| Some(c.box_id) != open_id || present.contains_key(item_id));
        if !keep {
            commands.entity(*e).despawn();
        }
        keep
    });
    for e in cards.0.values() {
        if let Ok(mut card) = existing.get_mut(*e) {
            let current = present.get(&card.item_id) == Some(&card.box_id);
            if card.current != current {
                card.current = current;
            }
        }
    }
    notes.0.retain(|id, _| present.contains_key(id));

    for (b, items) in showing {
        let area = interior(b.style);
        for item in items {
            let (face, key) = match &item.content {
                ItemContent::Place { lat, lon, .. } => {
                    let id = map::place_key(*lat, *lon);
                    ImageCache::load_from(&mut images, id, || Source::Map {
                        lat: *lat,
                        lon: *lon,
                    });
                    let ready = images.ready(id);
                    let texture = ready.map(|r| r.bevy.clone());
                    let key = hash_of((id, texture.is_some(), area.x.to_bits()));
                    let aspect = 4.0 / 3.0;
                    (Look::Photo { texture, aspect }, key)
                }
                ItemContent::Note { title, body } => {
                    let opens = item
                        .seal
                        .filter(|s| s.is_shut())
                        .map(|s| tf("Opens on {}", &[&web::local_text(s.opens_at)]));
                    let key = hash_of((title, body, &opens, area.x.to_bits()));
                    let texture = note_texture(
                        item.id,
                        hash_of((title, body, &opens)),
                        title,
                        body,
                        opens.as_deref(),
                        &mut notes,
                        &mut image_assets,
                        &mut toasts,
                    );
                    (Look::Note { texture }, key)
                }
                ItemContent::Image { image, .. } => {
                    ImageCache::load(&mut images, image);
                    let ready = images.ready(image.id);
                    let texture = ready.map(|r| r.bevy.clone());
                    let aspect = ready.map_or(1.0, |r| r.size[0] as f32 / r.size[1].max(1) as f32);
                    let key = hash_of((image.id, texture.is_some(), area.x.to_bits()));
                    (Look::Photo { texture, aspect }, key)
                }
            };
            let size = card_size(&face, area);
            let mut keep_anim = (0.0, -0.1);
            if let Some(e) = cards.0.get(&item.id).copied()
                && let Ok(mut card) = existing.get_mut(e)
            {
                if card.key == key && card.box_id == b.id {
                    card.current = true;
                    continue;
                }
                // Content or size changed: replace the card (keeping its animation state).
                keep_anim = (card.hover, card.appear);
                commands.entity(e).despawn();
            }
            let entity = spawn_card(
                &mut commands,
                &mut meshes,
                &mut materials,
                face,
                size,
                (b.id, item.id, key),
                keep_anim,
            );
            cards.0.insert(item.id, entity);
        }
    }
}

/// The items the box on the table shows: everything in it while open, else what lies on
/// its lid.
fn on_show<'a>(
    open: &'a OpenBox,
    selection: &Selection,
    room: &'a Room,
) -> Vec<(&'a MemoryBox, &'a [BoxItem])> {
    let open_box = shown(open, selection, room);
    room.on_table()
        .into_iter()
        .map(|b| match open_box {
            Some((o, items)) if o.id == b.id => (b, items),
            _ => (b, b.on_lid.as_slice()),
        })
        .collect()
}

/// Keeps the lid-top items of the open box (`MemoryBox::on_lid`) in step with its
/// contents as they are moved, so they stay put once the box is shut.
fn sync_lid_items(open: Res<OpenBox>, selection: Res<Selection>, mut room: ResMut<Room>) {
    if !open.is_changed() {
        return;
    }
    let Some((b, items)) = shown(&open, &selection, &room) else {
        return;
    };
    let on_lid: Vec<BoxItem> = items
        .iter()
        .filter(|i| {
            i.transform
                .is_some_and(|t| t.surface == ItemSurface::LidTop)
        })
        .cloned()
        .collect();
    if b.on_lid != on_lid {
        let id = b.id;
        if let Some(b) = room.get_mut(id) {
            b.on_lid = on_lid;
        }
    }
}

fn note_texture(
    item: Uuid,
    key: u64,
    title: &str,
    body: &str,
    // A sealed letter: what its envelope says about when.
    opens: Option<&str>,
    notes: &mut NoteTextures,
    images: &mut Assets<Image>,
    toasts: &mut Toasts,
) -> Option<Handle<Image>> {
    if let Some((k, handle)) = notes.0.get(&item)
        && *k == key
    {
        return Some(handle.clone());
    }
    let drawn = match opens {
        Some(opens) => web::render_envelope(title, opens),
        None => web::render_note(title, body),
    };
    match drawn {
        Ok(rgba) => {
            let (w, h) = web::NOTE_TEXTURE;
            let handle = images.add(Image::new(
                Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                TextureDimension::D2,
                rgba,
                TextureFormat::Rgba8UnormSrgb,
                RenderAssetUsages::RENDER_WORLD,
            ));
            notes.0.insert(item, (key, handle.clone()));
            Some(handle)
        }
        Err(e) => {
            toasts.error(crate::lang::tf("Could not draw a note: {}", &[&e]));
            None
        }
    }
}

const THICK: f32 = 0.004;

fn spawn_card(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    face: Look,
    size: Vec2,
    (box_id, item_id, key): (Uuid, Uuid, u64),
    (hover, appear): (f32, f32),
) -> Entity {
    let paper = Color::srgb(0.97, 0.95, 0.90);
    // Faces glow a little so writing and photos stay readable in the box's shade.
    let face_material = |texture: Option<Handle<Image>>, fallback: Color| StandardMaterial {
        base_color: if texture.is_some() {
            Color::WHITE
        } else {
            fallback
        },
        emissive: if texture.is_some() {
            LinearRgba::rgb(0.35, 0.33, 0.30)
        } else {
            LinearRgba::BLACK
        },
        emissive_texture: texture.clone(),
        base_color_texture: texture,
        perceptual_roughness: 0.85,
        ..default()
    };
    let (face_size, face_offset, material) = match face {
        Look::Note { texture } => (
            size - Vec2::splat(0.006),
            0.0,
            face_material(texture, paper),
        ),
        Look::Photo { texture, aspect } => {
            let k = polaroid_border(aspect);
            // Card height = photo height × (1 + 3.6k); the wider strip is at the front.
            let photo_h = size.y / (1.0 + 3.6 * k);
            let photo = Vec2::new(photo_h * aspect, photo_h);
            let offset = -size.y * 0.5 + k * photo_h + photo_h * 0.5;
            // A loaded photo is unlit: it shows its own colours, not tinted by the warm
            // lamp and the glow inside the box.
            let material = match texture {
                Some(texture) => StandardMaterial {
                    base_color_texture: Some(texture),
                    unlit: true,
                    ..default()
                },
                None => face_material(None, Color::srgb(0.78, 0.72, 0.62)),
            };
            (photo, offset, material)
        }
    };
    let brass = materials.add(StandardMaterial {
        base_color: Color::srgb(0.78, 0.6, 0.32),
        metallic: 1.0,
        perceptual_roughness: 0.3,
        emissive: LinearRgba::rgb(0.25, 0.18, 0.06),
        ..default()
    });
    let outline = commands
        .spawn((
            Mesh3d(meshes.add(Cuboid::new(size.x + 0.016, THICK * 0.5, size.y + 0.016))),
            MeshMaterial3d(brass.clone()),
            Transform::from_xyz(0.0, THICK * 0.25, 0.0),
            Visibility::Hidden,
            Pickable::IGNORE,
            bevy::light::NotShadowCaster,
        ))
        .id();
    let knob = commands
        .spawn((
            Knob,
            Mesh3d(meshes.add(Cylinder::new(0.022, 0.016).mesh().resolution(20))),
            MeshMaterial3d(brass),
            Transform::from_xyz(size.x * 0.5, THICK + 0.008, size.y * 0.5),
            Visibility::Hidden,
            // Grabbed by position (see `grab_selected`), not by picking.
            Pickable::IGNORE,
        ))
        .id();
    // The paper and the picture on it: what the pointer finds.
    let sheet = commands
        .spawn((
            Mesh3d(meshes.add(Cuboid::new(size.x, THICK, size.y))),
            MeshMaterial3d(materials.add(StandardMaterial {
                base_color: paper,
                perceptual_roughness: 0.9,
                ..default()
            })),
            Transform::from_xyz(0.0, THICK * 0.5, 0.0),
            Pickable::default(),
        ))
        .id();
    let face = commands
        .spawn((
            Mesh3d(meshes.add(Plane3d::new(Vec3::Y, face_size * 0.5))),
            MeshMaterial3d(materials.add(material)),
            Transform::from_xyz(0.0, THICK + 0.0008, face_offset),
            bevy::light::NotShadowCaster,
            Pickable::default(),
        ))
        .id();
    commands
        .spawn((
            ItemCard {
                box_id,
                item_id,
                size,
                key,
                current: true,
                surface: ItemSurface::Floor,
                on_face: Transform::from_scale(Vec3::splat(0.001)),
                extent: 0.0,
                hover,
                appear,
                outline,
                knob,
                sheets: [sheet, face],
            },
            Transform::from_scale(Vec3::splat(0.001)),
            Visibility::Hidden,
            DespawnOnExit(AppState::Room),
        ))
        .add_children(&[sheet, face, outline, knob])
        .observe(on_card_over)
        .observe(on_card_out)
        .observe(on_card_press)
        .observe(on_card_click)
        .id()
}

/// Keeps every card on its box (following the box's own animation): the contents of the
/// open box pop in as the lid opens and go once it has shut again, while things on top of
/// a lid always show.
fn pose_cards(
    mut commands: Commands,
    time: Res<Time>,
    open: Res<OpenBox>,
    selection: Res<Selection>,
    room: Res<Room>,
    focus: Res<ItemFocus>,
    entities: Res<BoxEntities>,
    mut cards: ResMut<Cards>,
    roots: Query<&Transform, With<BoxRoot>>,
    bodies: Query<(&Transform, &BoxBody), Without<BoxRoot>>,
    mut q: Query<
        (Entity, &mut ItemCard, &mut Transform, &mut Visibility),
        (Without<BoxRoot>, Without<BoxBody>),
    >,
    mut parts: Query<&mut Visibility, (Without<ItemCard>, Without<BoxRoot>, Without<BoxBody>)>,
    mut pickables: Query<&mut Pickable>,
) {
    let dt = time.delta_secs();
    let open_id = shown(&open, &selection, &room).map(|(b, _)| b.id);
    // Saved or automatic transform and stacking rank of every item shown, by box.
    let layout: HashMap<Uuid, HashMap<Uuid, (ItemTransform, usize)>> =
        on_show(&open, &selection, &room)
            .into_iter()
            .filter(|(_, items)| !items.is_empty())
            .map(|(b, items)| {
                let area = interior(b.style);
                let sizes: HashMap<Uuid, Vec2> = q
                    .iter()
                    .filter(|(_, c, _, _)| c.box_id == b.id)
                    .map(|(_, c, _, _)| (c.item_id, c.size))
                    .collect();
                (b.id, resolve(items, area, &sizes))
            })
            .collect();

    for (entity, mut card, mut transform, mut visibility) in &mut q {
        let frame = entities.root(card.box_id).zip(entities.body(card.box_id));
        let Some((b, root, (body_tf, body))) = frame.and_then(|(root, body)| {
            Some((
                room.get(card.box_id)?,
                roots.get(root).ok()?,
                bodies.get(body).ok()?,
            ))
        }) else {
            cards.0.retain(|_, e| *e != entity);
            commands.entity(entity).despawn();
            continue;
        };
        if !card.current && body.lid < 0.05 {
            if cards.0.get(&card.item_id) == Some(&entity) {
                cards.0.remove(&card.item_id);
            }
            commands.entity(entity).despawn();
            continue;
        }

        let style = b.style;
        // Where it lies in (or on) the box.
        if card.current
            && let Some((t, rank)) = layout.get(&card.box_id).and_then(|l| l.get(&card.item_id))
        {
            let area = Face::at(style, t.surface, body.lid, 0.0).area;
            let t = fit_in_box(*t, card.size, area);
            card.surface = t.surface;
            card.extent = (t.x * area.x).abs() + half_extents(&t, card.size).x;
            card.on_face =
                Transform::from_xyz(t.x * area.x, 0.002 + *rank as f32 * 0.0025, t.y * area.y)
                    .with_rotation(Quat::from_rotation_y(t.rotation))
                    .with_scale(Vec3::splat(t.scale));
        }

        let selected = focus.selected == Some(card.item_id);
        let hovered = focus.hovered == Some(card.item_id) || selected;
        let hover = approach(card.hover, if hovered { 1.0 } else { 0.0 }, dt, 12.0);
        // Things on the lid always show; the inside only while the lid is open.
        let visible = card.current && (card.surface == ItemSurface::LidTop || body.lid > 0.4);
        // Pop in steadily once the lid is open (staggered via negative starts); shrink fast.
        let appear = if visible {
            (card.appear + dt * 3.5).min(1.0)
        } else {
            approach(card.appear, 0.0, dt, 10.0)
        };
        if card.hover != hover || card.appear != appear {
            card.hover = hover;
            card.appear = appear;
        }

        // Ease-out-back pop as the card appears; lifts a little under the pointer.
        let a = appear.clamp(0.0, 1.0);
        let pop = 1.0 + 2.2 * (a - 1.0).powi(3) + 1.2 * (a - 1.0).powi(2);
        let mut local = card.on_face;
        local.translation.y += hover * 0.02 + (1.0 - a) * 0.15;
        local.scale *= pop.max(0.001);
        // The face moves with the lid, so it is worked out afresh every frame.
        let face = Face::at(style, card.surface, body.lid, card.extent);
        let world = root
            .mul_transform(*body_tf)
            .mul_transform(face.frame)
            .mul_transform(local);
        if *transform != world {
            *transform = world;
        }
        let vis = if a > 0.0 {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if *visibility != vis {
            *visibility = vis;
        }
        let marks = if selected && card.current {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        let knob = if b.role.can_add() {
            marks
        } else {
            Visibility::Hidden
        };
        for (part, vis) in [(card.outline, marks), (card.knob, knob)] {
            if let Ok(mut v) = parts.get_mut(part)
                && *v != vis
            {
                *v = vis;
            }
        }
        // Only the open box's contents can be picked up; on a shut box the pointer goes
        // through to the box (to open it, or move it).
        // Also things on the lid of a shut box: clicking one opens the box with it in hand.
        // The inside of the open box only while its lid is up (see `ShutLid`).
        let pickable = card.current
            && ((open_id == Some(card.box_id) && body.lid > 0.4)
                || card.surface == ItemSurface::LidTop);
        for sheet in card.sheets {
            if let Ok(mut p) = pickables.get_mut(sheet)
                && p.is_hoverable != pickable
            {
                *p = if pickable {
                    Pickable::default()
                } else {
                    Pickable::IGNORE
                };
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Moving items
// ---------------------------------------------------------------------------------------

/// What finding the point on a box's face under the pointer needs.
type BoxFrames<'w, 's> = (
    Res<'w, Room>,
    Res<'w, BoxEntities>,
    Single<'w, 's, (&'static Camera, &'static GlobalTransform), With<OrbitCamera>>,
    Query<'w, 's, &'static Transform, With<BoxRoot>>,
    Query<'w, 's, (&'static Transform, &'static BoxBody), Without<BoxRoot>>,
);

/// A face of a box (at its deepest, see [`Face::at`]) and its world transform.
fn world_face(box_id: Uuid, surface: ItemSurface, frames: &BoxFrames) -> Option<(Face, Affine3A)> {
    let (room, entities, _, roots, bodies) = frames;
    let b = room.get(box_id)?;
    let root = roots.get(entities.root(box_id)?).ok()?;
    let (body_tf, body) = bodies.get(entities.body(box_id)?).ok()?;
    // The top of the lid is only used shut (the lid goes down under an item put there),
    // so it is worked out on the shut lid even while the lid is still swinging. On the
    // open lid its front edge points up: an item just carried past the open lid would
    // read as dragged off its front and jump back inside, and so on every frame.
    let lid = if surface == ItemSurface::LidTop {
        0.0
    } else {
        body.lid
    };
    let face = Face::at(b.style, surface, lid, 0.0);
    let world = root
        .mul_transform(*body_tf)
        .mul_transform(face.frame)
        .compute_affine();
    Some((face, world))
}

fn pointer_ray(screen: Vec2, frames: &BoxFrames) -> Option<Ray3d> {
    let (camera, gt) = *frames.2;
    camera.viewport_to_world(gt, screen).ok()
}

/// Where `ray` meets the plane of a face: its distance and the face-local x/z.
/// With `facing`, only from the front of the face.
fn hit_face(ray: Ray3d, world: &Affine3A, facing: bool) -> Option<(f32, Vec2)> {
    let normal = world.transform_vector3(Vec3::Y).normalize_or_zero();
    if normal == Vec3::ZERO || (facing && ray.direction.dot(normal) > -0.05) {
        return None;
    }
    let dist = ray.intersect_plane(world.translation.into(), InfinitePlane3d::new(normal))?;
    let local = world.inverse().transform_point3(ray.get_point(dist));
    Some((dist, Vec2::new(local.x, local.z)))
}

/// The point under the pointer on face `surface` of a box, in face-local x/z.
fn face_point(
    screen: Vec2,
    box_id: Uuid,
    surface: ItemSurface,
    frames: &BoxFrames,
) -> Option<Vec2> {
    let (_, world) = world_face(box_id, surface, frames)?;
    hit_face(pointer_ray(screen, frames)?, &world, false).map(|(_, p)| p)
}

/// The nearest face of a box under the pointer that turns towards it, with the point
/// on it (face-local x/z).
fn pick_face(screen: Vec2, box_id: Uuid, frames: &BoxFrames) -> Option<(ItemSurface, Vec2)> {
    let ray = pointer_ray(screen, frames)?;
    ItemSurface::ALL
        .into_iter()
        // The top of the lid is reached another way (see `drag_grab`).
        .filter(|s| *s != ItemSurface::LidTop)
        .filter_map(|surface| {
            let (face, world) = world_face(box_id, surface, frames)?;
            let (dist, p) = hit_face(ray, &world, true)?;
            let inside = p.x.abs() <= face.area.x * 0.5 && p.y.abs() <= face.area.y * 0.5;
            inside.then_some((dist, surface, p))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, surface, p)| (surface, p))
}

/// Whether the pointer is past the top edge of the open lid (as seen from in front of
/// it), roughly within its width.
fn past_open_lid(screen: Vec2, box_id: Uuid, frames: &BoxFrames) -> bool {
    let (_, entities, _, _, bodies) = frames;
    let open_enough = entities
        .body(box_id)
        .and_then(|e| bodies.get(e).ok())
        .is_some_and(|(_, body)| body.lid > 0.7);
    let Some(ray) = pointer_ray(screen, frames) else {
        return false;
    };
    let Some((face, world)) = world_face(box_id, ItemSurface::LidInside, frames) else {
        return false;
    };
    // Face-local z runs from the lid's top edge (negative, open) towards its hinge.
    let half_depth = BoxDims::DEPTH * 0.5 + BoxDims::OVERHANG;
    open_enough
        && hit_face(ray, &world, true)
            .is_some_and(|(_, p)| p.y < -half_depth && p.x.abs() < face.area.x * 0.5 + 0.1)
}

/// Usable size of a face of a box (the same however far the lid is open).
fn face_area(b: &MemoryBox, surface: ItemSurface) -> Vec2 {
    Face::at(b.style, surface, 1.0, 0.0).area
}

/// The current transform of an item (saved or as laid out automatically).
fn current_transform(
    open: &OpenBox,
    room: &Room,
    box_id: Uuid,
    item_id: Uuid,
    size: Vec2,
) -> Option<ItemTransform> {
    let b = room.get(box_id)?;
    let items = &open.detail_for(box_id)?.items;
    let area = interior(b.style);
    let sizes = HashMap::from([(item_id, size)]);
    resolve(items, area, &sizes).get(&item_id).map(|(t, _)| *t)
}

fn set_local_transform(open: &mut OpenBox, box_id: Uuid, item_id: Uuid, t: ItemTransform) {
    if let Some(item) = open
        .detail
        .as_mut()
        .filter(|d| d.memory_box.id == box_id)
        .and_then(|d| d.items.iter_mut().find(|i| i.id == item_id))
    {
        item.transform = Some(t);
    }
}

fn top_layer(open: &OpenBox, box_id: Uuid) -> u32 {
    open.detail_for(box_id)
        .into_iter()
        .flat_map(|d| d.items.iter())
        .filter_map(|i| i.transform.map(|t| t.layer))
        .max()
        .unwrap_or(0)
}

/// Angle of a box-local x/z vector, matching `Quat::from_rotation_y`.
fn angle_of(v: Vec2) -> f32 {
    (-v.y).atan2(v.x)
}

fn wrap_angle(a: f32) -> f32 {
    (a + PI).rem_euclid(2.0 * PI) - PI
}

/// Starts moving (`knob == false`) or turning an item.
fn start_grab(
    screen: Vec2,
    card: &ItemCard,
    knob: bool,
    open: &OpenBox,
    frames: &BoxFrames,
    grab: &mut Grab,
    control: &mut CameraControl,
) {
    let room = &frames.0;
    let Some(start) = current_transform(open, room, card.box_id, card.item_id, card.size) else {
        return;
    };
    let (Some(hit), Some(b)) = (
        face_point(screen, card.box_id, start.surface, frames),
        room.get(card.box_id),
    ) else {
        return;
    };
    // Whoever may only look can pick things up to read them, but not move them.
    if !b.role.can_add() {
        return;
    }
    let area = face_area(b, start.surface);
    // Where it is shown (it may be shrunk to fit its face).
    let shown = fit_in_box(start, card.size, area);
    let center = Vec2::new(shown.x, shown.y) * area;
    let mode = if knob {
        GrabMode::Turn {
            center,
            from: hit - center,
        }
    } else {
        GrabMode::Move {
            offset: center - hit,
        }
    };
    grab.active = Some(GrabState {
        box_id: card.box_id,
        item_id: card.item_id,
        size: Some(card.size),
        surface: start.surface,
        mode,
        start,
        moved: false,
    });
    control.grabbed = true;
}

/// Pressing an item that isn't picked up yet picks it up (and starts moving it).
/// Presses on the item already in hand are handled by [`grab_selected`].
fn on_card_press(
    mut ev: On<PointerPress>,
    cards: Query<&ItemCard>,
    ui: Res<UiPointer>,
    open: Res<OpenBox>,
    selection: Res<Selection>,
    frames: BoxFrames,
    mut control: ResMut<CameraControl>,
    mut focus: ResMut<ItemFocus>,
    mut grab: ResMut<Grab>,
) {
    ev.propagate(false);
    if ev.button != PointerButton::Primary || ui.over_ui {
        return;
    }
    let Ok(card) = cards.get(ev.entity) else {
        return;
    };
    // Things on the lid of a shut box are taken on click instead (see `on_card_click`).
    let in_open_box =
        selection.selected == Some(card.box_id) && open.detail_for(card.box_id).is_some();
    if !card.current || !in_open_box || focus.selected == Some(card.item_id) {
        return;
    }
    focus.selected = Some(card.item_id);
    start_grab(
        ev.pointer.position,
        card,
        false,
        &open,
        &frames,
        &mut grab,
        &mut control,
    );
}

/// Turns a box-local x/z vector the way `Quat::from_rotation_y(angle)` does.
fn rotate(v: Vec2, angle: f32) -> Vec2 {
    let (s, c) = angle.sin_cos();
    Vec2::new(v.x * c + v.y * s, -v.x * s + v.y * c)
}

/// Where the pointer (mouse or first finger) is, if it was just pressed / is held.
pub fn pointer(
    buttons: &ButtonInput<MouseButton>,
    touches: &bevy::input::touch::Touches,
    window: &Window,
    just_pressed: bool,
) -> Option<Vec2> {
    let mouse = if just_pressed {
        buttons.just_pressed(MouseButton::Left)
    } else {
        buttons.pressed(MouseButton::Left)
    };
    if mouse {
        return window.cursor_position();
    }
    let mut touch = if just_pressed {
        touches.iter_just_pressed().next()
    } else {
        touches.iter().next()
    };
    touch.take().map(|t| t.position())
}

/// Two fingers down: that is for the camera (zoom, turn), whatever is under them.
pub fn pinching(touches: &bevy::input::touch::Touches) -> bool {
    touches.iter().nth(1).is_some()
}

/// Grabbing the item in hand, by its knob corner (turn and resize) or anywhere on it
/// (move). Worked out from the point under the pointer on the card's face rather than
/// by picking the small knob, so it is forgiving.
fn grab_selected(
    buttons: Res<ButtonInput<MouseButton>>,
    touches: Res<bevy::input::touch::Touches>,
    window: Single<&Window, With<bevy::window::PrimaryWindow>>,
    ui: Res<UiPointer>,
    focus: Res<ItemFocus>,
    cards: Res<Cards>,
    q: Query<&ItemCard>,
    open: Res<OpenBox>,
    frames: BoxFrames,
    mut grab: ResMut<Grab>,
    mut control: ResMut<CameraControl>,
) {
    if ui.over_ui || grab.active.is_some() || pinching(&touches) {
        return;
    }
    let Some(screen) = pointer(&buttons, &touches, &window, true) else {
        return;
    };
    let Some(card) = focus
        .selected
        .and_then(|id| cards.0.get(&id))
        .and_then(|e| q.get(*e).ok())
        .filter(|c| c.current)
    else {
        return;
    };
    let room = &frames.0;
    let (Some(t), Some(b)) = (
        current_transform(&open, room, card.box_id, card.item_id, card.size),
        room.get(card.box_id),
    ) else {
        return;
    };
    let Some(hit) = face_point(screen, card.box_id, t.surface, &frames) else {
        return;
    };
    let area = face_area(b, t.surface);
    // As shown (it may be shrunk to fit its face).
    let t = fit_in_box(t, card.size, area);
    let center = Vec2::new(t.x, t.y) * area;
    // The pointer in the card's own (unrotated, unscaled) frame.
    let local = rotate(hit - center, -t.rotation) / t.scale;
    let corner = card.size * 0.5;
    // Fingers are wider than a mouse pointer.
    let reach = if touches.iter().next().is_some() {
        0.12
    } else {
        0.06
    };
    let near_knob = (local - corner).length() * t.scale < reach;
    let on_card = local.x.abs() <= corner.x && local.y.abs() <= corner.y;
    if near_knob || on_card {
        start_grab(
            screen,
            card,
            near_knob,
            &open,
            &frames,
            &mut grab,
            &mut control,
        );
    }
}

/// Applies a drag (of a card or its knob) to the grabbed item's local transform.
fn drag_grab(screen: Vec2, grab: &mut Grab, open: &mut OpenBox, frames: &BoxFrames) {
    let Some(g) = grab.active.as_mut() else {
        return;
    };
    let Some(b) = frames.0.get(g.box_id) else {
        return;
    };
    let mut t = g.start;
    match g.mode {
        GrabMode::Move { offset } => {
            // The top of the lid faces away while the box is open, so it has rules of its
            // own: dragged up past the open lid, an item goes on top (and the lid shuts
            // under it, see `LidDown`); dragged off the shut lid's front, back inside.
            let lid_top = ItemSurface::LidTop;
            let switch = |g: &mut GrabState, surface, p| {
                g.surface = surface;
                g.mode = GrabMode::Move { offset: Vec2::ZERO };
                (surface, p)
            };
            let (surface, p) = if g.surface == lid_top {
                let Some(p) = face_point(screen, g.box_id, lid_top, frames) else {
                    return;
                };
                if p.y > face_area(b, lid_top).y * 0.5 + 0.06 {
                    switch(g, ItemSurface::Floor, Vec2::ZERO)
                } else {
                    (lid_top, p + offset)
                }
            } else if past_open_lid(screen, g.box_id, frames) {
                switch(g, lid_top, Vec2::ZERO)
            } else {
                // Onto whichever face of the box is under the pointer (centred on the pointer
                // when it changes face), else along the one it is on.
                match pick_face(screen, g.box_id, frames) {
                    Some((surface, p)) if surface != g.surface => {
                        g.surface = surface;
                        g.mode = GrabMode::Move { offset: Vec2::ZERO };
                        (surface, p)
                    }
                    Some((surface, p)) => (surface, p + offset),
                    None => match face_point(screen, g.box_id, g.surface, frames) {
                        Some(p) => (g.surface, p + offset),
                        None => return,
                    },
                }
            };
            let area = face_area(b, surface);
            let p = p / area;
            t.surface = surface;
            t.x = p.x.clamp(-0.5, 0.5);
            t.y = p.y.clamp(-0.5, 0.5);
            if let Some(size) = g.size {
                // Keep it on the face, but remember its size: a card squeezed onto a
                // low wall grows back when it goes back to the floor.
                let fitted = fit_in_box(t, size, area);
                t.x = fitted.x;
                t.y = fitted.y;
            }
        }
        GrabMode::Turn { center, from } => {
            let Some(hit) = face_point(screen, g.box_id, g.surface, frames) else {
                return;
            };
            let to = hit - center;
            if from.length() < 1e-4 || to.length() < 1e-4 {
                return;
            }
            let area = face_area(b, g.surface);
            let shown = g
                .size
                .map_or(g.start, |size| fit_in_box(g.start, size, area));
            t.rotation = wrap_angle(g.start.rotation + angle_of(to) - angle_of(from));
            t.scale = (shown.scale * to.length() / from.length()).clamp(0.3, 3.0);
            if let Some(size) = g.size {
                t = fit_in_box(t, size, area);
            }
        }
    }
    if t == g.start {
        return;
    }
    if !g.moved {
        // Picked up: it now lies on top of everything else.
        g.moved = true;
        g.start.layer = (top_layer(open, g.box_id) + 1).min(ItemTransform::MAX_LAYER);
    }
    t.layer = g.start.layer;
    set_local_transform(open, g.box_id, g.item_id, t);
}

/// Follows the pointer while an item is held.
fn drag_held(
    buttons: Res<ButtonInput<MouseButton>>,
    touches: Res<bevy::input::touch::Touches>,
    window: Single<&Window, With<bevy::window::PrimaryWindow>>,
    mut grab: ResMut<Grab>,
    mut open: ResMut<OpenBox>,
    frames: BoxFrames,
) {
    if grab.active.is_none() {
        return;
    }
    if let Some(screen) = pointer(&buttons, &touches, &window, false) {
        drag_grab(screen, &mut grab, &mut open, &frames);
    }
}

/// Ends a grab: saves where the item ended up.
fn finish_grab(grab: &mut Grab, open: &mut OpenBox, control: &mut CameraControl, api: &Api) {
    control.grabbed = false;
    let Some(g) = grab.active.take() else {
        return;
    };
    if !g.moved {
        return;
    }
    if let Some(t) = open
        .detail_for(g.box_id)
        .and_then(|d| d.items.iter().find(|i| i.id == g.item_id))
        .and_then(|i| i.transform)
    {
        *open.moving.entry(g.item_id).or_default() += 1;
        api.place_item(g.box_id, g.item_id, &t);
    }
}

/// Lets go once the mouse button / finger is released, or a second finger comes down.
fn release_grab(
    buttons: Res<ButtonInput<MouseButton>>,
    touches: Res<bevy::input::touch::Touches>,
    mut grab: ResMut<Grab>,
    mut open: ResMut<OpenBox>,
    mut control: ResMut<CameraControl>,
    api: Res<Api>,
) {
    let held = buttons.pressed(MouseButton::Left) || touches.iter().next().is_some();
    if grab.active.is_some() && (!held || pinching(&touches)) {
        finish_grab(&mut grab, &mut open, &mut control, &api);
    }
}

/// Applies [`PlaceItem`] requests (the box card's buttons): locally, then saved.
fn place_items(mut requests: MessageReader<PlaceItem>, mut open: ResMut<OpenBox>, api: Res<Api>) {
    for r in requests.read() {
        set_local_transform(&mut open, r.box_id, r.item_id, r.transform);
        *open.moving.entry(r.item_id).or_default() += 1;
        api.place_item(r.box_id, r.item_id, &r.transform);
    }
}

fn on_card_over(
    mut ev: On<PointerOver>,
    cards: Query<&ItemCard>,
    ui: Res<UiPointer>,
    mut focus: ResMut<ItemFocus>,
) {
    ev.propagate(false);
    if ui.over_ui {
        return;
    }
    if let Ok(card) = cards.get(ev.entity) {
        focus.hovered = Some(card.item_id);
    }
}

fn on_card_out(mut ev: On<PointerOut>, cards: Query<&ItemCard>, mut focus: ResMut<ItemFocus>) {
    ev.propagate(false);
    if let Ok(card) = cards.get(ev.entity)
        && focus.hovered == Some(card.item_id)
    {
        focus.hovered = None;
    }
}

/// Clicking something on the lid of a shut box opens the box with it in hand (and the
/// lid stays down, see [`LidDown`]). In the open box, picking up happens on press.
fn on_card_click(
    mut ev: On<PointerClick>,
    cards: Query<&ItemCard>,
    ui: Res<UiPointer>,
    control: Res<CameraControl>,
    mut selection: ResMut<Selection>,
    mut focus: ResMut<ItemFocus>,
) {
    // Keep the click from reaching the table (which would close the box).
    ev.propagate(false);
    if ev.button != PointerButton::Primary || ui.over_ui || control.moved {
        return;
    }
    let Ok(card) = cards.get(ev.entity) else {
        return;
    };
    if card.current && selection.selected != Some(card.box_id) {
        selection.selected = Some(card.box_id);
        focus.pending = Some((card.box_id, card.item_id));
    }
}

/// Puts the open box's lid down while the item in hand is on top of it, or while it is
/// shut on purpose ([`ShutLid`]).
fn update_lid_down(
    focus: Res<ItemFocus>,
    selection: Res<Selection>,
    open: Res<OpenBox>,
    room: Res<Room>,
    mut shut: ResMut<ShutLid>,
    mut lid_down: ResMut<LidDown>,
) {
    let on_top = |t: Option<ItemTransform>| t.is_some_and(|t| t.surface == ItemSurface::LidTop);
    // Something in hand that isn't on the lid (taken inside, or picked up there) opens
    // a lid shut on purpose; one on top keeps it shut.
    let in_hand_inside = focus.selected.is_some_and(|item| {
        !on_top(
            selection
                .selected
                .and_then(|b| open.detail_for(b))
                .and_then(|d| d.items.iter().find(|i| i.id == item))
                .and_then(|i| i.transform),
        )
    });
    if shut.0.is_some() && (shut.0 != selection.selected || in_hand_inside) {
        shut.0 = None;
    }
    let down = selection.selected.filter(|&box_id| {
        if shut.0 == Some(box_id) {
            return true;
        }
        match (open.detail_for(box_id), focus.selected, focus.pending) {
            (Some(d), Some(item), _) => on_top(
                d.items
                    .iter()
                    .find(|i| i.id == item)
                    .and_then(|i| i.transform),
            ),
            // Still opening: it was picked from the lid.
            (None, _, Some((b, item))) if b == box_id => room
                .get(box_id)
                .is_some_and(|b| b.on_lid.iter().any(|i| i.id == item)),
            _ => false,
        }
    });
    if lid_down.0 != down {
        lid_down.0 = down;
    }
}

/// Half the size of the rectangle a card of `size` (at scale 1) covers on its face, as
/// turned and scaled by `t`.
fn half_extents(t: &ItemTransform, size: Vec2) -> Vec2 {
    let (s, c) = t.rotation.sin_cos();
    Vec2::new(
        c.abs() * size.x + s.abs() * size.y,
        s.abs() * size.x + c.abs() * size.y,
    ) * 0.5
        * t.scale
}

/// Keeps a card of `size` (at scale 1) on a face of `area`: no bigger than the face, and
/// not poking past its edges however it is turned.
fn fit_in_box(mut t: ItemTransform, size: Vec2, area: Vec2) -> ItemTransform {
    let half = half_extents(&ItemTransform { scale: 1.0, ..t }, size);
    let max_scale = (area * 0.5 / half).min_element();
    t.scale = t.scale.min(max_scale).clamp(0.3, 3.0);
    let room = (area * 0.5 - half * t.scale).max(Vec2::ZERO) / area;
    t.x = t.x.clamp(-room.x, room.x);
    t.y = t.y.clamp(-room.y, room.y);
    t
}
