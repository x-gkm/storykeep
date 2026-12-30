//! Shared egui plumbing: the paper-and-ink theme and fonts (applied to every egui
//! context, including the floating 3D panels), the StoryKeep logo with its menu, toasts,
//! and the "is the pointer / keyboard on the UI" flags the 3D interaction systems consult.
//!
//! Almost all UI lives on floating cards in the scene (see [`crate::panels`]); only the
//! logo + menu, toasts and box name tags are drawn on the screen itself.

use bevy::prelude::*;
use bevy_egui::input::{FocusedNonWindowEguiContext, HoveredNonWindowEguiContext};
use bevy_egui::{
    EguiContext, EguiContexts, EguiGlobalSettings, EguiPlugin, EguiPrimaryContextPass,
    PrimaryEguiContext, egui,
};

use storykeep_shared::{BoxItem, BoxRole, ItemContent, TrashedBox, TrashedFrom, limits};
use uuid::Uuid;

use crate::api::{Api, ApiReply};
use crate::editor;
use crate::lang::{self, Lang, t, tf};
use crate::panels::{PanelContext, PanelKind, Panels};
use crate::account::Account;
use crate::auth::SessionCheck;
use crate::presence::Presence;
use crate::state::{AppState, Room, Selection, Session, Toast, Toasts, Undo};
use crate::web;

/// Screen-space drawing order within the primary egui pass.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UiSet {
    /// Things painted behind everything (e.g. box name tags).
    Background,
    /// Logo, menu, toasts.
    Overlay,
    End,
}

/// Whether the pointer / keyboard is taken by the UI. 3D input ignores them then.
///
/// Bare paper on a floating card doesn't take the pointer: clicks and drags there work
/// the camera.
#[derive(Resource, Default)]
pub struct UiPointer {
    /// The pointer is on something interactive (a widget on a card, the menu, toasts).
    pub over_ui: bool,
    /// The card the pointer is over, if any: the wheel (and a pinch) zooms it, not the
    /// scene.
    pub panel: Option<PanelKind>,
    pub wants_keyboard: bool,
}

/// Floating panels toggled from the menu.
#[derive(Resource, Default)]
pub struct UiToggles {
    pub people_open: bool,
    menu_open: bool,
    /// My deleted boxes, listed in the menu.
    trash_open: bool,
    trash: Option<Vec<TrashedBox>>,
    /// What was deleted from the boxes on my table.
    trash_items: Option<Vec<TrashedFrom>>,
    /// The list of my boxes in the menu is folded away.
    boxes_folded: bool,
    /// Asked whether to delete this box for good.
    confirm_purge: Option<Uuid>,
}

/// Puts another box on the table: whatever was open is shut.
fn switch_box(room: &mut Room, selection: &mut Selection, id: Uuid) {
    selection.selected = None;
    selection.hovered = None;
    room.put_on_table(id);
}

impl UiToggles {
    /// The menu or the friends card is over the left of the screen, where the card of the item
    /// in hand would be: that one steps aside.
    pub fn cover_left(&self) -> bool {
        self.menu_open || self.people_open
    }

    pub fn menu_open(&self) -> bool {
        self.menu_open
    }

    pub fn toggle_menu(&mut self) {
        self.menu_open = !self.menu_open;
    }

    /// False if it wasn't open.
    pub fn close_menu(&mut self) -> bool {
        std::mem::take(&mut self.menu_open)
    }
}

pub struct UiPlugin;

impl Plugin for UiPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(EguiPlugin::default())
            // The main camera gets the primary context explicitly (see `camera.rs`):
            // the floating panels have cameras of their own.
            .insert_resource(EguiGlobalSettings {
                auto_create_primary_context: false,
                ..default()
            })
            .init_resource::<UiPointer>()
            .init_resource::<UiToggles>()
            .configure_sets(
                EguiPrimaryContextPass,
                (UiSet::Background, UiSet::Overlay, UiSet::End).chain(),
            )
            .add_systems(PreUpdate, theme_new_contexts)
            .add_systems(Update, hear_trash.run_if(in_state(AppState::Room)))
            .add_systems(
                EguiPrimaryContextPass,
                (
                    logo_and_menu,
                    box_switcher.run_if(in_state(AppState::Room)),
                    toasts,
                    connection_badge.run_if(in_state(AppState::Room)),
                    boot_overlay,
                )
                    .in_set(UiSet::Overlay),
            )
            .add_systems(EguiPrimaryContextPass, vignette.before(UiSet::Background))
            .add_systems(EguiPrimaryContextPass, end_frame.in_set(UiSet::End))
            .add_systems(OnEnter(AppState::Login), |mut t: ResMut<UiToggles>| {
                *t = UiToggles::default();
            });
    }
}

/// Colours taken from the paper cards, ink and lacquer of the art style.
pub mod palette {
    use bevy_egui::egui::Color32;
    pub const PAPER: Color32 = Color32::from_rgb(246, 239, 226);
    pub const PAPER_EDGE: Color32 = Color32::from_rgb(214, 196, 166);
    pub const FIELD: Color32 = Color32::from_rgb(255, 252, 246);
    pub const FIELD_EDGE: Color32 = Color32::from_rgb(182, 159, 126);
    pub const INK: Color32 = Color32::from_rgb(34, 21, 14);
    pub const MUTED: Color32 = Color32::from_rgb(78, 58, 43);
    /// Lacquer red of primary buttons.
    pub const ACCENT: Color32 = Color32::from_rgb(140, 38, 26);
    pub const ACCENT_TEXT: Color32 = Color32::from_rgb(252, 240, 226);
    pub const BRASS: Color32 = Color32::from_rgb(176, 136, 70);
    pub const ERROR: Color32 = Color32::from_rgb(168, 50, 31);
    /// Name plates.
    pub const LEATHER: Color32 = Color32::from_rgb(50, 25, 19);
    /// Logo on the dark tablecloth.
    pub const CREAM: Color32 = Color32::from_rgb(240, 228, 208);
}

/// Font family of handwritten headings.
pub fn heading_family() -> egui::FontFamily {
    egui::FontFamily::Name("heading".into())
}

fn logo_family() -> egui::FontFamily {
    egui::FontFamily::Name("logo".into())
}

fn fonts() -> egui::FontDefinitions {
    use std::sync::Arc;
    let mut fonts = egui::FontDefinitions::empty();
    for (name, bytes) in [
        ("lato", &include_bytes!("../assets/fonts/Lato.ttf")[..]),
        ("kalam", &include_bytes!("../assets/fonts/Kalam.ttf")[..]),
        (
            "great_vibes",
            &include_bytes!("../assets/fonts/GreatVibes.ttf")[..],
        ),
    ] {
        fonts
            .font_data
            .insert(name.into(), Arc::new(egui::FontData::from_static(bytes)));
    }
    // Symbols and emoji, a little smaller to fit the text, as egui has them.
    for (name, bytes, scale) in [
        ("emoji", epaint_default_fonts::NOTO_EMOJI_REGULAR, 0.81),
        ("icons", epaint_default_fonts::EMOJI_ICON, 0.9),
    ] {
        let data = egui::FontData::from_static(bytes).tweak(egui::FontTweak {
            scale,
            ..default()
        });
        fonts.font_data.insert(name.into(), Arc::new(data));
    }
    for (family, first) in [
        (egui::FontFamily::Proportional, None),
        (egui::FontFamily::Monospace, None),
        (heading_family(), Some("kalam")),
        (logo_family(), Some("great_vibes")),
    ] {
        let names = first.into_iter().chain(["lato", "emoji", "icons"]);
        fonts
            .families
            .insert(family, names.map(Into::into).collect());
    }
    fonts
}

/// Applies the theme and fonts to a context.
pub fn apply_theme(ctx: &egui::Context) {
    use egui::{CornerRadius, FontFamily, FontId, Stroke, TextStyle};
    ctx.set_fonts(fonts());
    let mut visuals = egui::Visuals::light();
    visuals.panel_fill = palette::PAPER;
    visuals.window_fill = palette::PAPER;
    visuals.extreme_bg_color = palette::FIELD;
    visuals.faint_bg_color = egui::Color32::from_rgb(238, 228, 210);
    visuals.override_text_color = Some(palette::INK);
    // Hints in empty fields.
    visuals.weak_text_color = Some(egui::Color32::from_rgb(112, 92, 74));
    visuals.disabled_alpha = 0.75;
    // Lato's strokes are thin: inked a little fuller, they don't turn grey on the paper.
    visuals.text_options.color_transfer_function =
        egui::epaint::FontColorTransferFunction::TwoCoverageMinusCoverageSq;
    visuals.hyperlink_color = palette::ACCENT;
    visuals.selection.bg_fill = egui::Color32::from_rgb(226, 196, 160);
    visuals.selection.stroke = Stroke::new(1.0, palette::INK);
    visuals.text_edit_bg_color = Some(palette::FIELD);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.window_stroke = Stroke::new(1.0, palette::PAPER_EDGE);
    for w in [
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
        &mut visuals.widgets.noninteractive,
    ] {
        w.corner_radius = CornerRadius::same(5);
    }
    // Buttons: cream paper with a tan edge, warming on hover.
    let button = |w: &mut egui::style::WidgetVisuals, fill: egui::Color32, edge: egui::Color32| {
        w.weak_bg_fill = fill;
        w.bg_fill = fill;
        w.bg_stroke = Stroke::new(1.0, edge);
        w.fg_stroke = Stroke::new(1.0, palette::INK);
    };
    button(
        &mut visuals.widgets.inactive,
        egui::Color32::from_rgb(252, 247, 238),
        palette::FIELD_EDGE,
    );
    button(
        &mut visuals.widgets.hovered,
        egui::Color32::from_rgb(244, 232, 212),
        palette::BRASS,
    );
    button(
        &mut visuals.widgets.active,
        egui::Color32::from_rgb(232, 214, 186),
        palette::BRASS,
    );
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, palette::PAPER_EDGE);
    ctx.set_visuals(visuals);

    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Heading, FontId::new(26.0, heading_family())),
            (TextStyle::Body, FontId::new(15.5, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(15.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Small,
                FontId::new(13.5, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(13.5, FontFamily::Monospace),
            ),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(12.0, 5.0);
        style.spacing.interact_size.y = 28.0;
        style.spacing.text_edit_width = 200.0;
        // Selectable text would catch drags meant for the camera (see `UiPointer`).
        style.interaction.selectable_labels = false;
    });
}

fn theme_new_contexts(mut contexts: Query<&mut EguiContext, Added<EguiContext>>) {
    for mut ctx in &mut contexts {
        apply_theme(ctx.get_mut());
    }
}

/// A primary action button (lacquer red).
pub fn primary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(
        egui::RichText::new(text)
            .color(palette::ACCENT_TEXT)
            .strong(),
    )
    .fill(palette::ACCENT)
    .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgb(96, 24, 16)))
    .min_size(egui::vec2(0.0, 30.0))
}

/// Uppercase, letter-spaced subtitle (the art's small-caps lines).
pub fn small_caps(ui: &mut egui::Ui, text: &str) {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &lang::uppercase(text),
        0.0,
        egui::TextFormat {
            font_id: egui::FontId::proportional(12.0),
            color: palette::MUTED,
            extra_letter_spacing: 1.2,
            ..default()
        },
    );
    ui.label(job);
}

/// Handwritten card title.
pub fn title(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).font(egui::FontId::new(27.0, heading_family())));
}

/// A title that can be changed: with a pencil, and true if either was clicked. A long name
/// is cut off at `room`.
pub fn rename_title(
    ui: &mut egui::Ui,
    text: &str,
    size: f32,
    color: egui::Color32,
    room: f32,
) -> bool {
    let font = egui::FontId::new(size, heading_family());
    let galley = egui::WidgetText::from(egui::RichText::new(text).font(font).color(color))
        .into_galley(ui, Some(egui::TextWrapMode::Truncate), room, egui::TextStyle::Heading);
    let pencil = size * 0.62;
    let wanted = egui::vec2(galley.size().x + 10.0 + pencil, galley.size().y);
    let (rect, r) = ui.allocate_exact_size(wanted, egui::Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, text));
    let line = if r.hovered() || r.has_focus() {
        palette::BRASS
    } else {
        color.gamma_multiply(0.55)
    };
    let painter = ui.painter();
    painter.galley(rect.min, galley, color);
    // The pencil: its shaft slanting up to the right, and its tip.
    let at = |x: f32, y: f32| {
        egui::pos2(rect.right() - pencil, rect.center().y - pencil * 0.5)
            + egui::vec2(x, y) * pencil
    };
    let stroke = egui::Stroke::new(1.4, line);
    painter.add(egui::Shape::closed_line(
        vec![at(0.18, 0.62), at(0.72, 0.08), at(0.92, 0.28), at(0.38, 0.82), at(0.08, 0.92)],
        stroke,
    ));
    painter.line_segment([at(0.6, 0.2), at(0.8, 0.4)], stroke);
    r.on_hover_cursor(egui::CursorIcon::Text)
        .on_hover_text(t("Rename"))
        .clicked()
}

/// A strip of dark leather edged with brass: what is written on the table itself.
pub fn leather(radius: u8) -> egui::Frame {
    egui::Frame::new()
        .fill(palette::LEATHER)
        .stroke(egui::Stroke::new(1.2, palette::BRASS))
        .corner_radius(radius)
        .inner_margin(egui::Margin::symmetric(12, 4))
        .shadow(egui::Shadow {
            offset: [0, 3],
            blur: 9,
            spread: 0,
            color: egui::Color32::from_black_alpha(120),
        })
}

/// Field label above an input.
pub fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).size(14.5).color(palette::INK));
}

/// A [`primary_button`], or a plain one that can still be read while there is nothing to do.
pub fn primary_when(ui: &mut egui::Ui, ready: bool, text: &str) -> egui::Response {
    let button = if ready {
        primary_button(text)
    } else {
        egui::Button::new(muted(text)).min_size(egui::vec2(0.0, 30.0))
    };
    ui.add_enabled(ready, button)
}

/// One of a row of choices: the chosen one is underlined.
pub fn choice(ui: &mut egui::Ui, chosen: bool, text: &str) -> bool {
    let text = if chosen {
        egui::RichText::new(text).color(palette::ACCENT)
    } else {
        muted(text)
    };
    let r = ui.add(egui::Button::new(text).frame(false));
    if chosen || r.hovered() {
        let line = if chosen { palette::ACCENT } else { palette::FIELD_EDGE };
        ui.painter()
            .hline(r.rect.x_range(), r.rect.bottom() - 1.0, egui::Stroke::new(1.5, line));
    }
    r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// Three dots, and behind them what is seldom needed.
pub fn more_menu(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let (rect, r) = ui.allocate_exact_size(egui::vec2(30.0, 24.0), egui::Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, t("More")));
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&r));
    if open || r.hovered() || r.has_focus() {
        ui.painter()
            .rect_filled(rect, 5.0, ui.visuals().widgets.hovered.bg_fill);
    }
    for x in [-6.0, 0.0, 6.0] {
        ui.painter()
            .circle_filled(rect.center() + egui::vec2(x, 0.0), 1.8, palette::INK);
    }
    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
    // Leftwards: past the card's right edge there is nothing to draw on.
    let menu = egui::Popup::menu(&r).align(egui::RectAlign::BOTTOM_END);
    menu.show(|ui| {
        ui.set_width(210.0);
        add(ui);
    });
}

/// Muted secondary text.
pub fn muted(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text.into()).color(palette::MUTED)
}

/// `"2026-01-31"` style date for item metadata.
pub fn short_date(t: &chrono::DateTime<chrono::Utc>) -> String {
    let l = web::LocalTime::of(*t);
    match lang::get() {
        Lang::En => format!("{}-{:02}-{:02}", l.year, l.month, l.day),
        Lang::Tr => format!("{:02}.{:02}.{}", l.day, l.month, l.year),
    }
}

/// My deleted boxes, as the menu lists them.
fn hear_trash(mut replies: MessageReader<ApiReply>, mut toggles: ResMut<UiToggles>, api: Res<Api>) {
    for reply in replies.read() {
        match reply {
            ApiReply::Trash(Ok(boxes)) => toggles.trash = Some(boxes.clone()),
            ApiReply::TrashItems(Ok(items)) => toggles.trash_items = Some(items.clone()),
            ApiReply::Trash(Err(_)) | ApiReply::TrashItems(Err(_)) => toggles.trash_open = false,
            ApiReply::BoxRestored(_)
            | ApiReply::BoxDeleted { .. }
            | ApiReply::ItemRestored { .. }
            | ApiReply::ItemDeleted { .. }
            | ApiReply::Purged { .. }
                if toggles.trash_open =>
            {
                api.load_trash()
            }
            _ => {}
        }
    }
}

/// Whether something of the screen's own UI is at `at` (logical pixels).
pub fn covers(ctx: &egui::Context, at: Vec2) -> bool {
    let zoom = ctx.zoom_factor();
    layer_covers(ctx, egui::pos2(at.x / zoom, at.y / zoom))
}

fn layer_covers(ctx: &egui::Context, at: egui::Pos2) -> bool {
    ctx.layer_id_at(at)
        .is_some_and(|l| l.order != egui::Order::Background)
}

fn end_frame(
    hovered_panel: Option<Res<HoveredNonWindowEguiContext>>,
    focused_panel: Option<Res<FocusedNonWindowEguiContext>>,
    mut contexts: Query<(
        Entity,
        &mut EguiContext,
        Has<PrimaryEguiContext>,
        Option<&PanelContext>,
    )>,
    panels: Res<Panels>,
    toggles: Res<UiToggles>,
    mut pointer: ResMut<UiPointer>,
) {
    // One query for all contexts: `EguiContexts` would conflict with a second one.
    let mut primary = None;
    let mut panel_keyboard = false;
    let mut panel_captures = false;
    let mut over_panel = None;
    for (entity, mut ctx, is_primary, panel) in &mut contexts {
        let ctx = ctx.get_mut();
        if is_primary {
            primary = Some(ctx.clone());
            continue;
        }
        if focused_panel.as_ref().is_some_and(|f| f.0 == entity) {
            panel_keyboard = ctx.egui_wants_keyboard_input();
        }
        if let Some(PanelContext(kind)) = panel
            && hovered_panel.as_ref().is_some_and(|h| h.0 == entity)
        {
            over_panel = Some(*kind);
            panel_captures = panels.captures_pointer(*kind);
        }
    }
    let Some(ctx) = primary else {
        return;
    };
    // Name tags live on the background layer and don't count as UI.
    let over_screen_ui = ctx
        .input(|i| i.pointer.interact_pos())
        .is_some_and(|pos| layer_covers(&ctx, pos))
        || ctx.egui_is_using_pointer();
    // With the menu open, a click elsewhere only shuts it.
    let over_ui = over_screen_ui || panel_captures || toggles.menu_open;
    let wants_keyboard = ctx.egui_wants_keyboard_input() || panel_keyboard;
    let next = UiPointer {
        over_ui,
        panel: over_panel,
        wants_keyboard,
    };
    if pointer.over_ui != next.over_ui
        || pointer.panel != next.panel
        || pointer.wants_keyboard != next.wants_keyboard
    {
        *pointer = next;
    }
}

/// The script logo in the corner and its little menu.
fn logo_and_menu(
    mut contexts: EguiContexts,
    state: Res<State<AppState>>,
    session: Res<Session>,
    mut room: ResMut<Room>,
    mut selection: ResMut<Selection>,
    presence: Res<Presence>,
    mut toggles: ResMut<UiToggles>,
    mut account: ResMut<Account>,
    api: Res<Api>,
    pointer: (Res<ButtonInput<MouseButton>>, Res<Touches>, Single<&Window>),
) -> Result {
    let ctx = contexts.ctx_mut()?;
    let in_room = *state.get() == AppState::Room;
    let was_open = toggles.menu_open;
    let area = egui::Area::new(egui::Id::new("logo"))
        .anchor(egui::Align2::LEFT_TOP, egui::vec2(26.0, 14.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            ui.label(
                egui::RichText::new("StoryKeep")
                    .font(egui::FontId::new(46.0, logo_family()))
                    .color(palette::CREAM),
            );
            if !in_room {
                return;
            }
            let mut job = egui::text::LayoutJob::default();
            job.append(
                t("MENU"),
                0.0,
                egui::TextFormat {
                    font_id: egui::FontId::proportional(12.0),
                    color: palette::CREAM,
                    extra_letter_spacing: 2.0,
                    ..default()
                },
            );
            let r = ui.add(egui::Label::new(job).selectable(false)).rect;
            // A small chevron (none of the fonts has an arrow glyph), clickable too.
            let (cx, cy) = (r.right() + 9.0, r.center().y);
            let hit = r.with_max_x(cx + 6.0);
            let menu = ui.interact(hit, egui::Id::new("menu-toggle"), egui::Sense::click());
            let tip = if toggles.menu_open { -3.0 } else { 3.0 };
            ui.painter().line(
                vec![
                    egui::pos2(cx - 4.0, cy - tip),
                    egui::pos2(cx, cy + tip),
                    egui::pos2(cx + 4.0, cy - tip),
                ],
                egui::Stroke::new(1.4, palette::CREAM),
            );
            if menu.clicked() {
                toggles.menu_open = !toggles.menu_open;
            }
            if menu.has_focus() {
                ui.painter().rect_stroke(
                    hit.expand(4.0),
                    3.0,
                    egui::Stroke::new(1.5, palette::BRASS),
                    egui::StrokeKind::Outside,
                );
            }
            if menu.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if !toggles.menu_open {
                return;
            }
            ui.add_space(4.0);
            egui::Frame::new()
                .fill(palette::PAPER)
                .stroke(egui::Stroke::new(1.0, palette::PAPER_EDGE))
                .corner_radius(8)
                .inner_margin(egui::Margin::same(10))
                .shadow(egui::Shadow {
                    offset: [0, 4],
                    blur: 14,
                    spread: 0,
                    color: egui::Color32::from_black_alpha(90),
                })
                .show(ui, |ui| {
                    ui.set_min_width(200.0);
                    if let Some(me) = &session.me {
                        small_caps(ui, &tf("Keeper {}", &[&me.display_name]));
                        ui.add_space(2.0);
                    }
                    let item = |ui: &mut egui::Ui, text: &str| {
                        ui.add(
                            egui::Button::new(text)
                                .frame(false)
                                .min_size(egui::vec2(160.0, 26.0)),
                        )
                        .clicked()
                    };
                    if !room.boxes.is_empty() {
                        if fold_row(ui, t("My boxes"), !toggles.boxes_folded) {
                            toggles.boxes_folded = !toggles.boxes_folded;
                        }
                        if !toggles.boxes_folded
                            && let Some(id) = boxes_ui(ui, &room, &presence, &session)
                        {
                            switch_box(&mut room, &mut selection, id);
                            toggles.menu_open = false;
                        }
                        ui.separator();
                    }
                    if item(ui, t("New memory box")) {
                        api.create_box(&editor::new_box_request(&room));
                        toggles.menu_open = false;
                    }
                    let friends = if toggles.people_open {
                        t("Hide friends")
                    } else {
                        t("Friends")
                    };
                    if item(ui, friends) {
                        toggles.people_open = !toggles.people_open;
                        toggles.menu_open = false;
                    }
                    if item(ui, t("Recently deleted")) {
                        toggles.trash_open = !toggles.trash_open;
                        toggles.trash = None;
                        toggles.trash_items = None;
                        if toggles.trash_open {
                            api.load_trash();
                        }
                    }
                    if toggles.trash_open {
                        let toggles = &mut *toggles;
                        trash_ui(
                            ui,
                            toggles.trash.as_deref().zip(toggles.trash_items.as_deref()),
                            &mut toggles.confirm_purge,
                            &api,
                        );
                    }
                    ui.separator();
                    if item(ui, t("My account")) {
                        account.open(&session);
                        toggles.menu_open = false;
                    }
                    let other = lang::get().other();
                    if item(ui, other.name()) {
                        web::choose_language(other);
                    }
                    if item(ui, t("Log out")) {
                        api.logout();
                        toggles.menu_open = false;
                    }
                });
        });
    // A click anywhere else shuts the menu (on release: until then the click is the menu's,
    // see `end_frame`).
    let (mouse, touches, window) = pointer;
    let released = touches
        .iter_just_released()
        .map(|t| t.position())
        .chain(
            window
                .cursor_position()
                .filter(|_| mouse.just_released(MouseButton::Left)),
        )
        .any(|p| !area.response.rect.contains(egui::pos2(p.x, p.y)));
    if was_open && released {
        toggles.menu_open = false;
    }
    if room.loading && in_room {
        egui::Area::new(egui::Id::new("loading"))
            .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-20.0, 20.0))
            .show(ctx, |ui| {
                ui.add(egui::Spinner::new().color(palette::CREAM));
            });
    }
    Ok(())
}

/// A heading of the menu with an arrow that folds what is under it. True if clicked.
fn fold_row(ui: &mut egui::Ui, text: &str, unfolded: bool) -> bool {
    let (rect, r) = ui.allocate_exact_size(egui::vec2(170.0, 26.0), egui::Sense::click());
    let color = if r.hovered() {
        palette::ACCENT
    } else {
        palette::INK
    };
    let c = egui::pos2(rect.left() + 5.0, rect.center().y);
    let arrow = if unfolded {
        [(-4.0, -2.0), (0.0, 2.5), (4.0, -2.0)]
    } else {
        [(-2.0, -4.0), (2.5, 0.0), (-2.0, 4.0)]
    };
    ui.painter().line(
        arrow.map(|(x, y)| c + egui::vec2(x, y)).to_vec(),
        egui::Stroke::new(1.5, color),
    );
    ui.painter().text(
        egui::pos2(rect.left() + 16.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        egui::FontId::proportional(14.0),
        color,
    );
    r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// The boxes to choose from, in the menu; the one on the table is marked. Returns the one
/// clicked.
fn boxes_ui(
    ui: &mut egui::Ui,
    room: &Room,
    presence: &Presence,
    session: &Session,
) -> Option<Uuid> {
    let mut chosen = None;
    egui::ScrollArea::vertical()
        .id_salt("my-boxes")
        .max_height(230.0)
        .show(ui, |ui| {
            for b in &room.boxes {
                let on_table = room.is_on_table(b.id);
                let mut text = egui::text::LayoutJob::default();
                let part = |text: &mut egui::text::LayoutJob, s: &str, size: f32, color| {
                    text.append(
                        s,
                        0.0,
                        egui::TextFormat {
                            font_id: egui::FontId::proportional(size),
                            color,
                            ..default()
                        },
                    );
                };
                part(&mut text, &b.name, 14.0, palette::INK);
                let from = (b.role != BoxRole::Owner)
                    .then(|| tf("from {}", &[&b.owner.display_name]));
                for more in from.into_iter().chain(presence.line(b.id, session)) {
                    part(&mut text, &format!("  \u{00b7} {more}"), 11.0, palette::MUTED);
                }
                if ui.selectable_label(on_table, text).clicked() {
                    chosen = Some(b.id);
                }
            }
        });
    chosen
}

/// Arrows at the bottom of the screen to leaf through the boxes.
fn box_switcher(
    mut contexts: EguiContexts,
    mut room: ResMut<Room>,
    mut selection: ResMut<Selection>,
) -> Result {
    let (n, Some(at)) = (room.boxes.len(), room.position_on_table()) else {
        return Ok(());
    };
    if n < 2 || selection.selected.is_some() {
        return Ok(());
    }
    let ctx = contexts.ctx_mut()?;
    let mut step = 0;
    egui::Area::new(egui::Id::new("box-switcher"))
        .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -22.0))
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            leather(16).show(ui, |ui| {
                    ui.visuals_mut().override_text_color = Some(palette::CREAM);
                    ui.horizontal(|ui| {
                        let mut arrow = |text: &str, tip: &'static str| {
                            let text = egui::RichText::new(text).size(20.0);
                            ui.add(egui::Button::new(text).frame(false))
                                .on_hover_text(t(tip))
                                .clicked()
                        };
                        if arrow("\u{2039}", "Previous box") {
                            step = -1;
                        }
                        ui.label(format!("{} / {n}", at + 1));
                        let next = egui::RichText::new("\u{203a}").size(20.0);
                        if ui
                            .add(egui::Button::new(next).frame(false))
                            .on_hover_text(t("Next box"))
                            .clicked()
                        {
                            step = 1;
                        }
                    });
                });
        });
    if step != 0
        && let Some(id) = room.neighbour(step)
    {
        switch_box(&mut room, &mut selection, id);
    }
    Ok(())
}

/// The corners of the room fall into the dark, like in an old photograph.
fn vignette(mut contexts: EguiContexts) -> Result {
    const RINGS: u32 = 7;
    const SPOKES: u32 = 40;
    let ctx = contexts.ctx_mut()?;
    let screen = ctx.content_rect();
    let mut mesh = egui::Mesh::default();
    for ring in 0..=RINGS {
        let k = ring as f32 / RINGS as f32;
        let dark = (k * k * 105.0) as u8;
        // From an oval well inside the screen to one around its corners.
        let half = screen.size() * 0.5 * (0.85 + 0.6 * k);
        for spoke in 0..SPOKES {
            let (s, c) = (spoke as f32 / SPOKES as f32 * std::f32::consts::TAU).sin_cos();
            mesh.colored_vertex(
                screen.center() + egui::vec2(c * half.x, s * half.y),
                egui::Color32::from_rgba_unmultiplied(6, 3, 2, dark),
            );
        }
    }
    for ring in 0..RINGS {
        for spoke in 0..SPOKES {
            let at = |r: u32, s: u32| r * SPOKES + s % SPOKES;
            let (a, b) = (at(ring, spoke), at(ring, spoke + 1));
            let (c, d) = (at(ring + 1, spoke), at(ring + 1, spoke + 1));
            mesh.add_triangle(a, b, c);
            mesh.add_triangle(b, d, c);
        }
    }
    ctx.layer_painter(egui::LayerId::background())
        .add(egui::Shape::mesh(mesh));
    Ok(())
}

/// The boxes I deleted, in the menu.
/// Everything deleted lately: my boxes, and what was in the boxes on my table.
fn trash_ui(
    ui: &mut egui::Ui,
    trash: Option<(&[TrashedBox], &[TrashedFrom])>,
    confirm: &mut Option<Uuid>,
    api: &Api,
) {
    let Some((boxes, items)) = trash else {
        ui.spinner();
        return;
    };
    if boxes.is_empty() && items.is_empty() {
        ui.label(muted(t("Nothing was deleted")).small());
        return;
    }
    ui.set_width(300.0);
    egui::ScrollArea::vertical()
        .max_height(240.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for b in boxes {
                let what = tf("Box with {} things in it", &[&b.item_count]);
                match trash_row(ui, &b.name, &what, &b.deleted_at, confirm, b.id) {
                    Some(Gone::Back) => api.restore_box(b.id),
                    Some(Gone::ForGood) => api.purge_box(b.id),
                    None => {}
                }
            }
            for i in items {
                let item = &i.gone.item;
                let what = tf("From {}", &[&i.box_name]);
                let name = item_name(item);
                match trash_row(ui, name, &what, &i.gone.deleted_at, confirm, item.id) {
                    Some(Gone::Back) => api.restore_item(i.box_id, item.id),
                    Some(Gone::ForGood) => api.purge_item(i.box_id, item.id),
                    None => {}
                }
            }
        });
    ui.label(muted(kept_for()).small());
}

/// What to call an item in a list.
pub fn item_name(item: &BoxItem) -> &str {
    let name = match &item.content {
        ItemContent::Note { title, body } if title.is_empty() => body.trim(),
        ItemContent::Note { title, .. } => title,
        ItemContent::Place { name, .. } => name,
        ItemContent::Image { caption, .. } => caption,
    };
    match name.lines().next().unwrap_or_default() {
        "" if matches!(item.content, ItemContent::Image { .. }) => t("Photo"),
        "" => t("Note"),
        name => name,
    }
}

/// What to do with something in the trash.
pub enum Gone {
    Back,
    ForGood,
}

/// Something deleted: its name, where it was and how long it is still kept, with the
/// buttons to put it back or delete it for good.
pub fn trash_row(
    ui: &mut egui::Ui,
    name: &str,
    what: &str,
    deleted_at: &chrono::DateTime<chrono::Utc>,
    confirm: &mut Option<Uuid>,
    id: Uuid,
) -> Option<Gone> {
    let days = i64::from(limits::TRASH_DAYS) - (web::now() - *deleted_at).num_days();
    let left = tf("{} days left", &[&days.max(1)]);
    let mut chosen = None;
    let row = egui::vec2(ui.available_width(), 38.0);
    ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if purge_button(ui, confirm, id) {
            chosen = Some(Gone::ForGood);
        }
        if ui.small_button(t("Put back")).clicked() {
            chosen = Some(Gone::Back);
        }
        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.add(egui::Label::new(name).truncate())
                .on_hover_text(tf("Deleted on {}", &[&short_date(deleted_at)]));
            let line = if what.is_empty() {
                left
            } else {
                format!("{left} \u{00b7} {what}")
            };
            ui.add(egui::Label::new(muted(line).small()).truncate());
        });
    });
    chosen
}

/// Deletes something in the trash for good, asking once more. True when it should.
pub fn purge_button(ui: &mut egui::Ui, asked: &mut Option<Uuid>, id: Uuid) -> bool {
    let sure = *asked == Some(id);
    let text = if sure {
        egui::RichText::new(t("Sure?")).color(palette::ERROR)
    } else {
        muted("\u{00d7}")
    };
    let clicked = ui
        .add(egui::Button::new(text).small())
        .on_hover_text(t("Delete for good"))
        .clicked();
    if clicked {
        *asked = (!sure).then_some(id);
    }
    clicked && sure
}

/// How long deleted things are kept.
pub fn kept_for() -> String {
    tf(
        "Kept for {} days, then deleted for good",
        &[&limits::TRASH_DAYS],
    )
}

fn toasts(
    mut contexts: EguiContexts,
    mut toasts: ResMut<Toasts>,
    time: Res<Time>,
    api: Res<Api>,
) -> Result {
    const LIFETIME: f32 = 5.0;
    /// Longer with something to click.
    const UNDO_LIFETIME: f32 = 9.0;
    // An error stays until it is dismissed.
    let life = |toast: &Toast| {
        if toast.error {
            f32::MAX
        } else if toast.undo.is_some() {
            UNDO_LIFETIME
        } else {
            LIFETIME
        }
    };
    if toasts.list.is_empty() {
        return Ok(());
    }
    let ctx = contexts.ctx_mut()?;
    let dt = time.delta_secs();
    let mut dismissed = None;
    egui::Area::new(egui::Id::new("toasts"))
        // Above the arrows (`box_switcher`).
        .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -66.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            for (i, toast) in toasts.list.iter().enumerate() {
                let fade = ((life(toast) - toast.age) / 0.4).clamp(0.0, 1.0);
                let color = if toast.error {
                    palette::ERROR
                } else {
                    palette::INK
                };
                let frame = egui::Frame::new()
                    .fill(palette::PAPER.gamma_multiply(fade))
                    .stroke(egui::Stroke::new(
                        1.0,
                        palette::PAPER_EDGE.gamma_multiply(fade),
                    ))
                    .corner_radius(8)
                    .inner_margin(egui::Margin::symmetric(16, 9));
                let response = frame
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(&toast.text).color(color.gamma_multiply(fade)),
                            );
                            let label = match toast.undo {
                                Some(Undo::Reload) => t("Reload"),
                                _ => t("Undo"),
                            };
                            if let Some(undo) = toast.undo
                                && ui.button(label).clicked()
                            {
                                match undo {
                                    Undo::Reload => web::reload(),
                                    Undo::Box(id) => api.restore_box(id),
                                    Undo::Item { box_id, item_id } => {
                                        api.restore_item(box_id, item_id)
                                    }
                                }
                                dismissed = Some(i);
                            }
                            if toast.error
                                && ui
                                    .add(egui::Button::new("\u{00d7}").frame(false))
                                    .on_hover_text(t("Close"))
                                    .clicked()
                            {
                                dismissed = Some(i);
                            }
                        });
                    })
                    .response;
                // (A click sense over the whole toast would take the button's clicks.)
                if toast.undo.is_none() && !toast.error && response.interact(egui::Sense::click()).clicked() {
                    dismissed = Some(i);
                }
            }
        });
    if let Some(i) = dismissed {
        toasts.list.remove(i);
    }
    for t in &mut toasts.list {
        t.age += dt;
    }
    toasts.list.retain(|t| t.age < life(t));
    ctx.request_repaint();
    Ok(())
}

/// A word in the corner while live updates are interrupted.
fn connection_badge(
    mut contexts: EguiContexts,
    mut replies: MessageReader<ApiReply>,
    time: Res<Time<Real>>,
    mut lost: Local<Option<f32>>,
) -> Result {
    for reply in replies.read() {
        match reply {
            ApiReply::LiveLost => *lost = Some(0.0),
            ApiReply::LiveConnected => *lost = None,
            _ => {}
        }
    }
    let Some(since) = lost.as_mut() else {
        return Ok(());
    };
    *since += time.delta_secs();
    // Most of the time it is back before anybody would notice.
    if *since < 1.5 {
        return Ok(());
    }
    egui::Area::new(egui::Id::new("connection"))
        .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-20.0, 16.0))
        .show(contexts.ctx_mut()?, |ui| {
            leather(12).show(ui, |ui| {
                    ui.visuals_mut().override_text_color = Some(palette::CREAM);
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(13.0).color(palette::BRASS));
                        ui.label(t("Reconnecting\u{2026}"));
                    });
                });
        });
    Ok(())
}

fn boot_overlay(
    mut contexts: EguiContexts,
    state: Res<State<AppState>>,
    check: Res<SessionCheck>,
) -> Result {
    if *state.get() != AppState::Boot {
        return Ok(());
    }
    let ctx = contexts.ctx_mut()?;
    egui::Area::new(egui::Id::new("boot"))
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().color(palette::CREAM));
                ui.label(
                    egui::RichText::new(if check.failing() {
                        t("The server can't be reached. Trying again\u{2026}")
                    } else {
                        t("Opening your keepsakes\u{2026}")
                    })
                    .color(palette::CREAM),
                );
            });
        });
    Ok(())
}
