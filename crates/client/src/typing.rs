//! Typing on phones. What egui draws are no real text fields, so a phone neither opens its
//! keyboard for them nor corrects, pastes or deletes in them the way it does elsewhere. There,
//! touching a field opens a real one at the top of the page (`#typing` in `index.html`),
//! above the keyboard, and what is written in it goes into the field.
//!
//! Browsers open the keyboard only while they handle the touch itself, before a system
//! could run. So the page is told every frame where the fields are and what is in them
//! ([`tell_page`]), and opens the real one by itself.
//!
//! Every text field is made by [`singleline`] or [`multiline`].

use std::cell::RefCell;

use bevy::prelude::*;
use bevy_egui::{EguiPostUpdateSet, PrimaryEguiContext, egui};
use serde::{Deserialize, Serialize};

use crate::panels::{PanelKind, PanelPoints};
use crate::web;

/// The field being written in on the page.
#[derive(Deserialize, Clone)]
struct Typing {
    id: String,
    text: String,
    /// The real field is gone again: this is all there will be.
    done: bool,
    /// ... because Enter was pressed.
    enter: bool,
}

/// A field drawn this frame.
struct Field {
    id: egui::Id,
    /// The card it is on (`None`: right on the screen).
    panel: Option<PanelKind>,
    /// Where it can be touched, in points of its context.
    rect: Option<egui::Rect>,
    label: String,
    text: String,
    lines: bool,
    limit: usize,
    /// It wants the keyboard without having been touched.
    open: bool,
}

/// What the page is told about a field.
#[derive(Serialize, PartialEq)]
struct Told {
    id: String,
    /// Its corners on the canvas, in CSS pixels.
    corners: Option<[[i32; 2]; 4]>,
    label: String,
    text: String,
    lines: bool,
    limit: usize,
    open: bool,
}

thread_local! {
    static TYPING: RefCell<Option<Typing>> = const { RefCell::new(None) };
    static FIELDS: RefCell<Vec<Field>> = const { RefCell::new(Vec::new()) };
}

pub struct TypingPlugin;

impl Plugin for TypingPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(PreUpdate, hear_page)
            .add_systems(
                PostUpdate,
                tell_page
                    .after(EguiPostUpdateSet::EndPass)
                    .after(TransformSystems::Propagate),
            );
    }
}

fn hear_page() {
    let heard = web::typing().and_then(|json| serde_json::from_str(&json).ok());
    TYPING.with_borrow_mut(|t| *t = heard);
}

/// A text field of one line, looked after by `look`. Returns its response and whether Enter
/// was pressed in it.
pub fn singleline(
    ui: &mut egui::Ui,
    text: &mut String,
    label: &str,
    limit: usize,
    look: impl for<'t> FnOnce(egui::TextEdit<'t>) -> egui::TextEdit<'t>,
) -> (egui::Response, bool) {
    let edit = egui::TextEdit::singleline(text).char_limit(limit);
    let r = ui.add(look(edit));
    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    let typed = follow(ui, &r, text, label, limit, false);
    (r, enter || typed)
}

/// A text field of several lines.
pub fn multiline(
    ui: &mut egui::Ui,
    text: &mut String,
    label: &str,
    limit: usize,
    look: impl for<'t> FnOnce(egui::TextEdit<'t>) -> egui::TextEdit<'t>,
) -> egui::Response {
    let edit = egui::TextEdit::multiline(text).char_limit(limit);
    let r = ui.add(look(edit));
    follow(ui, &r, text, label, limit, true);
    r
}

/// Opens the page's field for `r` although it wasn't touched (it is new and has the keyboard).
/// Call it right after making it.
pub fn open(r: &egui::Response) {
    FIELDS.with_borrow_mut(|fields| {
        if let Some(f) = fields.iter_mut().rfind(|f| f.id == r.id) {
            f.open = true;
        }
    });
}

/// Takes over what is written on the page, and notes the field for [`tell_page`]. True if
/// Enter was pressed there.
fn follow(
    ui: &egui::Ui,
    r: &egui::Response,
    text: &mut String,
    label: &str,
    limit: usize,
    lines: bool,
) -> bool {
    let mut enter = false;
    let id = name(r.id);
    let typing = TYPING.with_borrow(|t| t.clone()).filter(|t| t.id == id);
    if let Some(typing) = typing {
        let typed: String = typing.text.chars().take(limit).collect();
        if *text != typed {
            *text = typed;
        } else if typing.done {
            // Only now: whoever asked for the field has seen all of the text by then.
            enter = typing.enter;
            r.surrender_focus();
            web::typing_heard();
            TYPING.set(None);
        }
        ui.ctx().request_repaint();
    }
    let rect = r.rect.intersect(ui.clip_rect());
    // Not where a menu covers it.
    let seen = ui.is_enabled()
        && rect.is_positive()
        && ui
            .ctx()
            .layer_id_at(rect.center())
            .is_none_or(|l| l == r.layer_id);
    FIELDS.with_borrow_mut(|fields| {
        // (A pass may be repeated: the last one counts.)
        fields.retain(|f| f.id != r.id);
        fields.push(Field {
            id: r.id,
            panel: crate::panels::kind_of(ui.ctx()),
            rect: seen.then_some(rect),
            label: label.to_owned(),
            text: text.clone(),
            lines,
            limit,
            open: false,
        });
    });
    enter
}

fn name(id: egui::Id) -> String {
    format!("{:x}", id.value())
}

fn tell_page(
    points: PanelPoints,
    mut primary: Query<&mut bevy_egui::EguiContext, With<PrimaryEguiContext>>,
    mut last: Local<Vec<Told>>,
) {
    let fields = FIELDS.take();
    if fields.is_empty() && last.is_empty() {
        return;
    }
    let Ok(mut screen) = primary.single_mut() else {
        return;
    };
    let screen = screen.get_mut();
    let told: Vec<Told> = fields
        .into_iter()
        .map(|f| {
            let corners = f.rect.and_then(|r| {
                let corners = [
                    r.left_top(),
                    r.right_top(),
                    r.right_bottom(),
                    r.left_bottom(),
                ];
                let Some(kind) = f.panel else {
                    let zoom = screen.zoom_factor();
                    return Some(corners.map(|p| Vec2::new(p.x, p.y) * zoom));
                };
                let on: Vec<Vec2> = corners
                    .into_iter()
                    .map_while(|p| points.on_screen(kind, p))
                    .collect();
                let on: [Vec2; 4] = on.try_into().ok()?;
                // Something on the screen itself (the menu) may cover the card.
                let middle = (on[0] + on[2]) * 0.5;
                let free = !crate::ui::covers(screen, middle);
                free.then_some(on)
            });
            Told {
                id: name(f.id),
                corners: corners.map(|c| c.map(|p| [p.x.round() as i32, p.y.round() as i32])),
                label: f.label,
                text: f.text,
                lines: f.lines,
                limit: f.limit,
                open: f.open,
            }
        })
        .collect();
    if *last != told {
        if let Ok(json) = serde_json::to_string(&told) {
            web::show_fields(&json);
        }
        *last = told;
    }
}
