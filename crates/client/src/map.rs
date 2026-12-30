//! Places: choosing a point on a map to put on a card, and the map pictures themselves.
//! Maps are OpenStreetMap's, fetched by the browser tile by tile and only when one is
//! looked at; names are looked up with its search (Nominatim) when asked to.

use bevy::prelude::*;
use bevy_egui::{EguiTextureHandle, EguiUserTextures, egui};
use storykeep_shared::limits;
use uuid::Uuid;

use crate::api::Api;
use crate::images::{ImageCache, Source};
use crate::lang::{t, tf};
use crate::panels::keep_wheel;
use crate::typing;
use crate::ui::{palette, primary_when};

pub const TILE: f64 = 256.0;
/// Maps are printed on the card's paper rather than shining white.
const PAPER_TINT: egui::Color32 = egui::Color32::from_rgb(250, 236, 212);
const MIN_ZOOM: u32 = 2;
const MAX_ZOOM: u32 = 18;
/// Zoom of the picture on a place's card.
pub const CARD_ZOOM: u32 = 13;
pub const ATTRIBUTION: &str = "\u{00a9} OpenStreetMap";

/// Web Mercator: 0..1 across the world, from its top left.
pub fn project(lat: f64, lon: f64) -> [f64; 2] {
    let s = lat.clamp(-85.0, 85.0).to_radians().sin();
    let y = 0.5 - ((1.0 + s) / (1.0 - s)).ln() / (4.0 * std::f64::consts::PI);
    [(lon + 180.0) / 360.0, y]
}

fn unproject([x, y]: [f64; 2]) -> (f64, f64) {
    let lat = (std::f64::consts::PI * (1.0 - 2.0 * y)).sinh().atan();
    (lat.to_degrees(), x.rem_euclid(1.0) * 360.0 - 180.0)
}

pub fn tile_url(z: u32, x: i64, y: i64) -> String {
    format!("https://tile.openstreetmap.org/{z}/{x}/{y}.png")
}

/// Where a tile is kept in the [`ImageCache`].
fn tile_key(z: u32, x: i64, y: i64) -> Uuid {
    Uuid::from_u128(
        (0x7469_6c65_u128 << 96) | ((z as u128) << 64) | ((x as u128) << 32) | y as u128,
    )
}

/// Where the map picture of a place is kept in the [`ImageCache`].
pub fn place_key(lat: f64, lon: f64) -> Uuid {
    Uuid::from_u128(((lat.to_bits() as u128) << 64) | lon.to_bits() as u128)
}

/// The place on a map service of its own.
pub fn yandex_url(lat: f64, lon: f64) -> String {
    format!("https://yandex.com.tr/harita/?pt={lon:.6},{lat:.6}&z=15&l=map")
}

/// Coordinates in what somebody pasted: "36.85, 28.27", or a link from Yandex (`ll=` or
/// `pt=`, longitude first) or Google Maps (`@` or `q=`, latitude first).
pub fn parse_position(text: &str) -> Option<(f64, f64)> {
    let text = text.trim().replace("%2C", ",").replace("%2c", ",");
    let pair = |s: &str| {
        let s = s.trim_start();
        let end = s
            .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | ',' | ' ')))
            .unwrap_or(s.len());
        let mut n = s[..end].split(',').map(|n| n.trim().parse::<f64>());
        Some((n.next()?.ok()?, n.next()?.ok()?))
    };
    let after = |key: &str| text.find(key).and_then(|i| pair(&text[i + key.len()..]));
    let (lat, lon) = if text.contains("yandex") {
        let (lon, lat) = after("pt=").or_else(|| after("ll="))?;
        (lat, lon)
    } else if text.starts_with("http") {
        after("@").or_else(|| after("q="))?
    } else {
        pair(&text).filter(|_| !text.contains(char::is_alphabetic))?
    };
    ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)).then_some((lat, lon))
}

/// A place found by name.
#[derive(Debug, Clone)]
pub struct Found {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

/// Choosing a place for a new card.
pub struct Picker {
    /// Middle of the view ([`project`]ed) and its zoom.
    center: [f64; 2],
    zoom: u32,
    marker: Option<(f64, f64)>,
    name: String,
    query: String,
    found: Vec<Found>,
    note: Option<String>,
    busy: bool,
    wheel: f32,
    pub adding: bool,
}

impl Default for Picker {
    fn default() -> Self {
        Self {
            // Turkey.
            center: project(39.0, 35.0),
            zoom: 5,
            marker: None,
            name: String::new(),
            query: String::new(),
            found: Vec::new(),
            note: None,
            busy: false,
            wheel: 0.0,
            adding: false,
        }
    }
}

impl Picker {
    fn go(&mut self, lat: f64, lon: f64) {
        self.marker = Some((lat, lon));
        self.center = project(lat, lon);
        self.zoom = self.zoom.max(13);
        self.note = None;
    }

    pub fn located(&mut self, result: &Result<(f64, f64), String>) {
        self.busy = false;
        match result {
            Ok((lat, lon)) => self.go(*lat, *lon),
            Err(_) => self.note = Some(t("Could not find out where you are").into()),
        }
    }

    pub fn found(&mut self, result: &Result<Vec<Found>, String>) {
        self.busy = false;
        self.note = None;
        match result {
            Ok(found) if found.is_empty() => self.note = Some(t("Nothing found").into()),
            Ok(found) => self.found = found.clone(),
            Err(e) => self.note = Some(tf("Could not search: {}", &[e])),
        }
    }

    /// Returns the name and position once "add" is clicked.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        cache: &mut ResMut<ImageCache>,
        textures: &mut EguiUserTextures,
        api: &Api,
    ) -> Option<(String, f64, f64)> {
        let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(
            row,
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                let ready = !self.busy && !self.query.trim().is_empty();
                let mut go = ui
                    .add_enabled(ready, egui::Button::new(t("Search")))
                    .clicked();
                let (_, enter) = typing::singleline(
                    ui,
                    &mut self.query,
                    t("Town, address or map link"),
                    300,
                    |edit| {
                        edit.hint_text(t("Town, address or map link"))
                            .margin(egui::Margin::symmetric(8, 6))
                            .desired_width(f32::INFINITY)
                    },
                );
                go |= ready && enter;
                if go {
                    self.found.clear();
                    if let Some((lat, lon)) = parse_position(&self.query) {
                        self.go(lat, lon);
                    } else {
                        self.busy = true;
                        api.search_place(self.query.trim().to_owned());
                    }
                }
            },
        );
        if let Some(note) = &self.note {
            ui.colored_label(palette::ERROR, note);
        }
        let mut picked = None;
        for f in &self.found {
            if ui
                .add(egui::Button::new(&f.name).frame(false).truncate())
                .clicked()
            {
                picked = Some(f.clone());
            }
        }
        if let Some(f) = picked {
            self.go(f.lat, f.lon);
            if self.name.is_empty() {
                let short = f.name.split(',').next().unwrap_or_default();
                self.name = short.trim().chars().take(limits::NOTE_TITLE_MAX).collect();
            }
            self.found.clear();
        }
        self.map(ui, cache, textures, api);
        // Nothing to name before there is a place.
        self.marker?;
        ui.add_space(4.0);
        typing::singleline(
            ui,
            &mut self.name,
            t("Name of the place"),
            limits::NOTE_TITLE_MAX,
            |edit| {
                edit.hint_text(t("Name of the place"))
                    .margin(egui::Margin::symmetric(8, 6))
                    .desired_width(f32::INFINITY)
            },
        );
        let ready = !self.name.trim().is_empty() && !self.adding;
        let add = primary_when(ui, ready, t("Put it in the box")).clicked();
        let (lat, lon) = self.marker.filter(|_| add)?;
        self.adding = true;
        Some((self.name.trim().to_owned(), lat, lon))
    }

    /// The map itself: drag to move, wheel to zoom, click to mark.
    fn map(
        &mut self,
        ui: &mut egui::Ui,
        cache: &mut ResMut<ImageCache>,
        textures: &mut EguiUserTextures,
        api: &Api,
    ) {
        // Tiles pixel for pixel where the card is drawn finely, or their letters blur.
        let tile = (TILE / f64::from(ui.ctx().pixels_per_point())).clamp(TILE * 0.6, TILE);
        let size = egui::vec2(ui.available_width(), 260.0);
        let (rect, r) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
        let world = tile * f64::from(1 << self.zoom);
        let d = r.drag_delta();
        self.center[0] -= f64::from(d.x) / world;
        self.center[1] = (self.center[1] - f64::from(d.y) / world).clamp(0.0, 1.0);
        let from_middle = |p: egui::Pos2| p - rect.center();
        if r.clicked()
            && let Some(p) = r.interact_pointer_pos()
        {
            let v = from_middle(p);
            self.marker = Some(unproject([
                self.center[0] + f64::from(v.x) / world,
                self.center[1] + f64::from(v.y) / world,
            ]));
        }
        if r.contains_pointer() {
            keep_wheel(ui.ctx());
            self.wheel += ui.input(|i| i.smooth_scroll_delta.y);
            if self.wheel.abs() > 40.0 {
                self.zoom = if self.wheel > 0.0 {
                    (self.zoom + 1).min(MAX_ZOOM)
                } else {
                    (self.zoom - 1).max(MIN_ZOOM)
                };
                self.wheel = 0.0;
            }
        }

        let world = tile * f64::from(1 << self.zoom);
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 4.0, egui::Color32::from_rgb(222, 216, 204));
        // Where a projected point is on the card.
        let center = self.center;
        let at = |[x, y]: [f64; 2]| {
            rect.center()
                + egui::vec2(
                    ((x - center[0]) * world) as f32,
                    ((y - center[1]) * world) as f32,
                )
        };
        let n = 1_i64 << self.zoom;
        let first = |c: f64, half: f32| ((c * world - f64::from(half)) / tile).floor() as i64;
        let last = |c: f64, half: f32| ((c * world + f64::from(half)) / tile).floor() as i64;
        let half = size * 0.5;
        for ty in first(center[1], half.y).max(0)..=last(center[1], half.y).min(n - 1) {
            for tx in first(center[0], half.x)..=last(center[0], half.x) {
                let (z, x) = (self.zoom, tx.rem_euclid(n));
                let key = tile_key(z, x, ty);
                ImageCache::load_from(cache, key, || Source::Tile(tile_url(z, x, ty)));
                let Some(ready) = cache.ready(key) else {
                    continue;
                };
                let id = textures.add_image(EguiTextureHandle::Weak(ready.bevy.id()));
                let min = at([tx as f64 / n as f64, ty as f64 / n as f64]);
                painter.image(
                    id,
                    egui::Rect::from_min_size(min, egui::Vec2::splat(tile as f32 + 0.5)),
                    egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                    PAPER_TINT,
                );
            }
        }
        if let Some((lat, lon)) = self.marker {
            pin(&painter, at(project(lat, lon)));
        }
        let text = painter.layout_no_wrap(
            ATTRIBUTION.into(),
            egui::FontId::proportional(9.5),
            palette::INK,
        );
        let corner = rect.right_bottom() - text.size() - egui::vec2(4.0, 2.0);
        painter.rect_filled(
            egui::Rect::from_min_size(corner, text.size()).expand(2.0),
            0.0,
            egui::Color32::from_white_alpha(190),
        );
        painter.galley(corner, text, palette::INK);
        // Rounded like the fields: paper over the corners, then an edge.
        painter.rect_stroke(
            rect,
            6.0,
            egui::Stroke::new(4.0, palette::PAPER),
            egui::StrokeKind::Outside,
        );
        painter.rect_stroke(
            rect,
            6.0,
            egui::Stroke::new(1.0, palette::FIELD_EDGE),
            egui::StrokeKind::Inside,
        );

        // On the map itself: closer, further away, and to where I am.
        let button = egui::Vec2::splat(28.0);
        let corner = rect.right_top() + egui::vec2(-36.0, 8.0);
        for (i, (text, by)) in [("+", 1), ("\u{2212}", -1)].into_iter().enumerate() {
            let at = corner + egui::vec2(0.0, i as f32 * 32.0);
            if ui
                .put(
                    egui::Rect::from_min_size(at, button),
                    egui::Button::new(text),
                )
                .clicked()
            {
                self.zoom = self
                    .zoom
                    .saturating_add_signed(by)
                    .clamp(MIN_ZOOM, MAX_ZOOM);
            }
        }
        let below = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 8.0, rect.bottom() - 36.0),
            egui::pos2(rect.right() - 110.0, rect.bottom() - 8.0),
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(below)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
            |ui| {
                if ui
                    .add_enabled(!self.busy, egui::Button::new(t("Where I am")))
                    .clicked()
                {
                    self.busy = true;
                    api.locate();
                }
                if self.busy {
                    ui.spinner();
                }
            },
        );
        if self.marker.is_none() {
            let text = painter.layout_no_wrap(
                t("Click the map to mark the place.").into(),
                egui::FontId::proportional(13.5),
                palette::INK,
            );
            let place = egui::Rect::from_min_size(rect.min + egui::vec2(16.0, 12.0), text.size());
            painter.rect_filled(place.expand2(egui::vec2(8.0, 4.0)), 5.0, palette::PAPER);
            painter.galley(place.min, text, palette::INK);
        }
    }
}

/// A map pin with its tip at `at`.
fn pin(painter: &egui::Painter, at: egui::Pos2) {
    let head = at - egui::vec2(0.0, 18.0);
    painter.add(egui::Shape::convex_polygon(
        vec![
            head + egui::vec2(-7.0, 4.0),
            head + egui::vec2(7.0, 4.0),
            at,
        ],
        palette::ACCENT,
        egui::Stroke::NONE,
    ));
    painter.circle_filled(head, 8.0, palette::ACCENT);
    painter.circle_filled(head, 3.2, palette::PAPER);
}
