//! What is used of the plan and of the chat's memory: a small gauge under the text box and
//! the details behind it.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::Duration;

use eframe::egui::{
    Align, Color32, CursorIcon, Frame, Layout, Margin, Painter, Pos2, Rect, RichText, Role, Sense,
    Shape, Stroke, Ui, WidgetInfo, pos2, vec2,
};

use super::chat::pill_popup;
use super::icons;
use super::theme::{self, *};
use super::widgets::{Button, draw_icon, draw_line, line};
use crate::model::Model;
use crate::text::limits::{Limits, Memory, Window, tokens};
use crate::text::time;

/// Older numbers are asked for again when the details are opened.
const FRESH: i64 = 30;

fn color(used: u32) -> Color32 {
    match used {
        ..=75 => ACCENT,
        76..=90 => ORANGE,
        _ => RED,
    }
}

/// A ring that fills up as the limit is used.
fn ring(painter: &Painter, center: Pos2, used: u32) {
    const RADIUS: f32 = 6.0;
    const WIDTH: f32 = 2.5;
    painter.circle_stroke(center, RADIUS, Stroke::new(WIDTH, BORDER_STRONG));
    let steps = (used * 32).div_ceil(100);
    if steps > 0 {
        let end = TAU * used as f32 / 100.0;
        let point = |step: u32| {
            let angle = end * step as f32 / steps as f32 - FRAC_PI_2;
            center + RADIUS * vec2(angle.cos(), angle.sin())
        };
        let points = (0..=steps).map(point).collect();
        painter.add(Shape::line(points, Stroke::new(WIDTH, color(used))));
    }
}

/// `narrow` leaves only the ring.
pub fn pill(ui: &mut Ui, model: &mut Model, id: &str, narrow: bool) {
    let now = time::now_ms() / 1000;
    let memory = model.chats.runtime(id).and_then(|rt| rt.memory.clone());
    let limits = model.chats.limits.clone();
    let wanted = model.chats.get(id).and_then(|chat| chat.model.clone());
    let current = memory.as_ref().map(|memory| memory.model.clone());
    let current = wanted.or(current).unwrap_or_default();
    let tightest = limits.as_ref().and_then(|(l, _)| l.tightest(&current, now));
    let used = tightest.map(|window| window.used(now));
    let text = match (tightest, used) {
        (
            Some(Window {
                resets_at: Some(at),
                ..
            }),
            Some(100),
        ) => {
            trf!(
                "Лимит до {}",
                "Limit until {}",
                time::moment(*at, now).trim_start_matches(tr!("в ", "at "))
            )
        }
        (_, Some(100)) => tr!("Лимит исчерпан", "Limit reached").to_string(),
        (_, Some(used)) => trf!("Использовано {used} %", "{used} % used"),
        _ => tr!("Лимиты", "Limits").to_string(),
    };

    let color = match used {
        Some(100) => RED,
        _ => TEXT,
    };
    let galley = (!narrow).then(|| line(ui, &text, theme::sans(TEXT_SIZE), color, 180.0));
    let width = galley
        .as_ref()
        .map_or(26.0, |galley| galley.size().x + 34.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, 22.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &text));
    if response.hovered() {
        ui.painter().rect_filled(rect, 6.0, BG_HOVER);
    }
    let center = pos2(rect.left() + 13.0, rect.center().y);
    match used {
        Some(used) => ring(ui.painter(), center, used),
        None => draw_icon(ui.painter(), center, icons::GAUGE, 14.0, TEXT_DIM),
    }
    if let Some(galley) = galley {
        draw_line(ui.painter(), rect.left() + 25.0, center.y, galley);
    }
    let response = response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tr!(
            "Сколько использовано из лимитов",
            "How much of the limits is used"
        ));
    if used.is_some() {
        // The time goes on, and with it what is written here.
        ui.ctx().request_repaint_after(Duration::from_secs(30));
    }
    if response.clicked() && limits.as_ref().is_none_or(|(_, at)| now - at > FRESH) {
        model.refresh_limits(id);
    }
    pill_popup(&response).show(|ui| {
        ui.set_width(320.0);
        let margin = Margin::symmetric(8, 6);
        Frame::new().inner_margin(margin).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            details(ui, model, id, limits.as_ref(), memory.as_ref(), now);
        });
    });
}

fn details(
    ui: &mut Ui,
    model: &mut Model,
    id: &str,
    limits: Option<&(Limits, i64)>,
    memory: Option<&Memory>,
    now: i64,
) {
    let loading = model.chats.limits_loading();
    let height = vec2(ui.available_width(), 24.0);
    ui.allocate_ui_with_layout(height, Layout::left_to_right(Align::Center), |ui| {
        ui.label(
            RichText::new(tr!("Лимиты", "Limits"))
                .font(theme::bold(14.0))
                .color(TEXT_BRIGHT),
        );
        if let Some(plan) = limits.and_then(|(limits, _)| limits.plan.as_ref()) {
            let plan = RichText::new(trf!("план {plan}", "{plan} plan"));
            ui.label(plan.size(12.0).color(TEXT_DIM));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let button =
                Button::icon(icons::REFRESH_CW, tr!("Обновить лимиты", "Refresh limits")).small();
            let button = button.color(TEXT_DIM).busy(loading);
            if button.hint(ui, tr!("Обновить", "Refresh")).clicked() && !loading {
                model.refresh_limits(id);
            }
            if let Some((_, at)) = limits {
                let at = RichText::new(time::relative(*at, now));
                ui.label(at.size(11.0).color(TEXT_DIM));
            }
        });
    });
    ui.add_space(6.0);
    let note = |ui: &mut Ui, text: &str| {
        ui.label(RichText::new(text).size(12.0).color(TEXT_DIM));
        ui.add_space(6.0);
    };
    match limits {
        None if loading => note(
            ui,
            tr!("Узнаю, сколько использовано…", "Checking how much is used…"),
        ),
        None => note(
            ui,
            tr!(
                "Пока неизвестно. Нажмите «Обновить» или отправьте сообщение.",
                "Not known yet. Click “Refresh” or send a message."
            ),
        ),
        Some((limits, _)) if limits.windows.is_empty() => {
            let plan = limits.plan.is_some();
            note(
                ui,
                match plan {
                    true => tr!(
                        "Программа не сообщила о лимитах плана.",
                        "The program did not report the limits of the plan."
                    ),
                    false => tr!(
                        "Лимитов подписки нет: вход не через подписку, оплата по расходу.",
                        "There are no subscription limits: you are not signed in with a \
                         subscription and pay for usage."
                    ),
                },
            );
            if limits.cost > 0.0 {
                note(
                    ui,
                    &trf!(
                        "Этот чат стоил примерно ${:.2}.",
                        "This chat has cost about ${:.2}.",
                        limits.cost
                    ),
                );
            }
        }
        Some((limits, _)) => {
            for window in &limits.windows {
                let when = match window.resets_at {
                    _ if window.is_over(now) => tr!("Обновился", "Has been reset").to_string(),
                    Some(at) => trf!(
                        "Обновится через {}, {}",
                        "Resets in {}, {}",
                        time::span(at - now),
                        time::moment(at, now)
                    ),
                    None => String::new(),
                };
                gauge(ui, &window.title, window.used(now), &when);
            }
        }
    }
    if let Some(memory) = memory {
        ui.separator();
        ui.add_space(8.0);
        let (used, total) = (tokens(memory.used), tokens(memory.total));
        let text = trf!(
            "Занято {used} из {total} токенов",
            "{used} of {total} tokens in use"
        );
        gauge(
            ui,
            tr!("Память этого чата", "Memory of this chat"),
            memory.percent(),
            &text,
        );
    }
}

fn gauge(ui: &mut Ui, title: &str, used: u32, text: &str) {
    let height = if text.is_empty() { 36.0 } else { 56.0 };
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let value = match used {
        100 => tr!("исчерпан", "used up").to_string(),
        used => trf!("использовано {used} %", "{used} % used"),
    };
    response.widget_info(|| {
        WidgetInfo::labeled(Role::ProgressIndicator, true, format!("{title}: {value}"))
    });
    let y = rect.top() + 8.0;
    let strong = if used > 75 { color(used) } else { TEXT_BRIGHT };
    let value = line(ui, &value, theme::bold(TEXT_SIZE), strong, 140.0);
    let right = rect.right() - value.size().x;
    draw_line(ui.painter(), right, y, value);
    let title = line(
        ui,
        title,
        theme::sans(TEXT_SIZE),
        TEXT,
        right - rect.left() - 8.0,
    );
    draw_line(ui.painter(), rect.left(), y, title);
    let bar = Rect::from_min_size(
        pos2(rect.left(), rect.top() + 20.0),
        vec2(rect.width(), 6.0),
    );
    ui.painter().rect_filled(bar, 3.0, BG_INPUT);
    if used > 0 {
        let width = (bar.width() * used as f32 / 100.0).max(bar.height());
        let full = bar.with_max_x(bar.left() + width);
        ui.painter().rect_filled(full, 3.0, color(used));
    }
    let text = line(ui, text, theme::sans(11.5), TEXT_DIM, rect.width());
    draw_line(ui.painter(), rect.left(), rect.top() + 36.0, text);
}
