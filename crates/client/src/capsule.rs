//! Time capsules and sealed letters: choosing when something may be opened, and what is
//! shown until then. The rules are the server's (`storykeep_shared::Seal`): nobody gets
//! to see inside early, and what was opened can't be sealed again.

use bevy::prelude::*;
use bevy_egui::egui;
use chrono::{DateTime, TimeDelta, Utc};
use storykeep_shared::{MemoryBox, Seal};
use uuid::Uuid;

use crate::api::Api;
use crate::lang::{t, tf};
use crate::ui::{muted, palette, primary_button, small_caps};
use crate::web::{self, LocalTime};

/// The moment being chosen.
#[derive(Default)]
pub struct When(Option<LocalTime>);

impl When {
    /// Quick choices and the exact moment. `None` while it isn't in the future.
    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<DateTime<Utc>> {
        let now = web::now();
        let at = self
            .0
            .get_or_insert_with(|| LocalTime::of(now + TimeDelta::days(365)));
        ui.horizontal_wrapped(|ui| {
            for (label, after) in [
                ("In 2 minutes", TimeDelta::minutes(2)),
                ("In a month", TimeDelta::days(30)),
                ("In a year", TimeDelta::days(365)),
                ("In 10 years", TimeDelta::days(3652)),
            ] {
                if ui.small_button(t(label)).clicked() {
                    // Up to the next full minute.
                    *at = LocalTime::of(now + after + TimeDelta::seconds(59));
                }
            }
        });
        ui.horizontal(|ui| {
            let mut field = |v: &mut u32, range: std::ops::RangeInclusive<u32>, digits: usize| {
                ui.add(
                    egui::DragValue::new(v)
                        .range(range)
                        .speed(0.1)
                        .custom_formatter(move |n, _| format!("{:0digits$}", n as u32)),
                );
            };
            field(&mut at.day, 1..=31, 2);
            field(&mut at.month, 1..=12, 2);
            field(&mut at.year, 2020..=2200, 4);
            field(&mut at.hour, 0..=23, 2);
            field(&mut at.minute, 0..=59, 2);
        });
        ui.label(muted(t("Day, month, year, hour, minute: click to type, or drag.")).small());
        let utc = at.to_utc();
        let ok = utc.filter(|u| *u > now);
        if ok.is_none() {
            ui.colored_label(palette::ERROR, t("Choose a moment in the future"));
        }
        ok
    }
}

/// "3 days 4 hours" until `at`.
pub fn time_left(at: DateTime<Utc>) -> String {
    let left = (at - web::now()).num_seconds().max(0);
    let (days, hours, minutes) = (left / 86_400, left / 3600 % 24, left / 60 % 60);
    if days >= 365 {
        tf("{} years {} days", &[&(days / 365), &(days % 365)])
    } else if days > 0 {
        tf("{} days {} hours", &[&days, &hours])
    } else if hours > 0 {
        tf("{} hours {} minutes", &[&hours, &minutes])
    } else {
        tf("{} minutes {} seconds", &[&minutes, &(left % 60)])
    }
}

pub fn is_due(seal: &Seal) -> bool {
    seal.opens_at <= web::now()
}

/// What a name tag says about a capsule still shut.
pub fn tag(seal: &Seal) -> String {
    if is_due(seal) {
        t("ready to open").into()
    } else {
        tf("opens on {}", &[&web::local_text(seal.opens_at)])
    }
}

/// When it opens and how long that is, or a button to open it: true when clicked.
pub fn shut_ui(ui: &mut egui::Ui, seal: &Seal, may_open: bool, open: &'static str) -> bool {
    if is_due(seal) {
        ui.label(egui::RichText::new(t("The time has come.")).strong());
        if may_open {
            return ui.add(primary_button(t(open))).clicked();
        }
        ui.label(muted(t("Somebody who can add to this box may open it.")).small());
    } else {
        ui.label(tf("Opens on {}", &[&web::local_text(seal.opens_at)]));
        ui.label(
            egui::RichText::new(time_left(seal.opens_at))
                .size(20.0)
                .color(palette::ACCENT),
        );
        // The countdown runs.
        ui.ctx().request_repaint();
    }
    false
}

/// The box card of a time capsule still shut.
pub fn sealed_box_ui(ui: &mut egui::Ui, b: &MemoryBox, seal: &Seal, api: &Api) {
    small_caps(ui, t("Time capsule"));
    ui.add_space(4.0);
    if shut_ui(ui, seal, b.role.can_add(), "Open the capsule") {
        api.open_capsule(b.id);
    }
    ui.add_space(4.0);
    ui.label(
        muted(tf(
            "{} things are sealed inside. Until it is opened nobody can see or change them, its owner neither.",
            &[&b.item_count],
        ))
        .small(),
    );
}

/// The "Capsule" tab.
#[derive(Resource, Default)]
pub struct CapsuleTab {
    when: When,
    sure: Option<Uuid>,
}

pub fn tab_ui(ui: &mut egui::Ui, b: &MemoryBox, tab: &mut CapsuleTab, api: &Api) {
    if let Some(Seal {
        opened_at: Some(at),
        ..
    }) = b.seal
    {
        ui.label(tf(
            "This was a time capsule. It was opened on {} and can't be sealed again.",
            &[&web::local_text(at)],
        ));
        return;
    }
    ui.label(muted(t(
        "Seal this box as a time capsule: what is in it stays hidden from everybody, \
         you too, until the moment you choose. It can't be opened early, and once opened \
         it can't be sealed again."
    )));
    ui.add_space(6.0);
    let when = tab.when.ui(ui);
    ui.add_space(6.0);
    if tab.sure == Some(b.id) {
        if let Some(at) = when {
            ui.colored_label(
                palette::ERROR,
                tf(
                    "Nobody can undo this. Seal it until {}?",
                    &[&web::local_text(at)],
                ),
            );
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(when.is_some(), primary_button(t("Yes, seal it")))
                .clicked()
                && let Some(at) = when
            {
                api.seal_box(b.id, at);
                tab.sure = None;
            }
            if ui.button(t("Cancel")).clicked() {
                tab.sure = None;
            }
        });
    } else if ui
        .add_enabled(when.is_some(), primary_button(t("Seal the box\u{2026}")))
        .clicked()
    {
        tab.sure = Some(b.id);
    }
}
