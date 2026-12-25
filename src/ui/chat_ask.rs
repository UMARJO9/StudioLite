//! What the chat program asks the user: permissions, questions, approval of a plan.

use eframe::egui::{
    Frame, Id, Key, Label, Margin, RichText, Role, ScrollArea, Sense, Stroke, TextEdit, Ui,
    WidgetInfo, pos2, vec2,
};

use super::theme::{self, *};
use super::widgets::*;
use super::{diff, icons};
use crate::model::Model;
use crate::model::chats::{Answer, Pending, Question};
use crate::text::chat_protocol::Decision;

/// Shows the oldest request of the chat, if there is one. Returns whether it was answered.
pub fn show(ui: &mut Ui, model: &mut Model, id: &str) -> bool {
    let count = model.chats.runtime(id).map_or(0, |rt| rt.requests.len());
    let project = model.project.path().unwrap_or("").to_string();
    let Some(pending) = model.chats.runtime_mut(id).requests.front_mut() else {
        return false;
    };
    let max_height = (ui.ctx().content_rect().height() * 0.4).max(120.0);
    let frame = Frame::new()
        .fill(BG_PANEL)
        .stroke(Stroke::new(1.0, ORANGE))
        .corner_radius(10)
        .inner_margin(Margin::symmetric(12, 10));
    // The boxes for text of two requests in a row must not be mixed up.
    let salt = Id::unique(("ask", id, &pending.request.id));
    let builder = eframe::egui::UiBuilder::new().scope_id(salt);
    let decision = ui
        .scope_builder(builder, |ui| {
            let decision = frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 8.0;
                match pending.request.tool.as_str() {
                    "AskUserQuestion" if !pending.answers.is_empty() => {
                        questions(ui, pending, max_height)
                    }
                    "ExitPlanMode" => plan(ui, pending),
                    _ => permission(ui, pending, &project, count, max_height),
                }
            });
            decision.inner
        })
        .inner;
    ui.add_space(8.0);
    let answered = decision.is_some();
    if let Some(decision) = decision {
        model.decide(id, decision);
    }
    answered
}

fn title(ui: &mut Ui, text: &str) {
    let text = RichText::new(text).font(theme::bold(TEXT_SIZE));
    ui.add(Label::new(text.color(TEXT_BRIGHT)).wrap());
}

/// The box for a comment and the button that declines. Enter in the box declines, too.
fn decline(ui: &mut Ui, pending: &mut Pending, button: &str, hint: &str) -> Option<Decision> {
    let mut decision = None;
    if Button::text(button).outlined().show(ui).clicked() {
        decision = Some(Decision::Deny(pending.comment.clone()));
    }
    let comment = TextEdit::singleline(&mut pending.comment)
        .hint_text(hint)
        .margin(vec2(8.0, 6.0))
        .desired_width(ui.available_width().max(80.0));
    let response = ui.add(comment);
    let enter = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    if enter && !pending.comment.trim().is_empty() {
        decision = Some(Decision::Deny(pending.comment.clone()));
    }
    decision
}

fn permission(
    ui: &mut Ui,
    pending: &mut Pending,
    project: &str,
    count: usize,
    max_height: f32,
) -> Option<Decision> {
    let request = &pending.request;
    let input = &request.input;
    let text = |key: &str| input[key].as_str().unwrap_or("");
    let heading = match request.tool.as_str() {
        "Bash" | "PowerShell" => tr!("Выполнить команду?", "Run the command?").to_string(),
        "Edit" => tr!("Изменить файл?", "Edit the file?").to_string(),
        "Write" => tr!("Записать файл?", "Write the file?").to_string(),
        "WebFetch" => tr!("Открыть страницу в интернете?", "Open the web page?").to_string(),
        "WebSearch" => tr!("Искать в интернете?", "Search the web?").to_string(),
        tool => trf!("Разрешить {tool}?", "Allow {tool}?"),
    };
    ui.horizontal(|ui| {
        title(ui, &heading);
        if count > 1 {
            let more = trf!("и ещё {}", "and {} more", count - 1);
            ui.label(RichText::new(more).size(11.0).color(TEXT_DIM));
        }
    });
    let body = match request.tool.as_str() {
        "Edit" | "Write" => relative(text("file_path"), project).to_string(),
        "Bash" | "PowerShell" => text("command").to_string(),
        "WebFetch" => text("url").to_string(),
        "WebSearch" => text("query").to_string(),
        _ => serde_json::to_string_pretty(input).unwrap_or_default(),
    };
    ScrollArea::vertical()
        .max_height(max_height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            code(ui, &body);
            if let Some(changes) = &pending.diff {
                diff::show(ui, changes, usize::MAX - 2);
            }
        });
    if !request.description.is_empty() && pending.diff.is_none() {
        let text = RichText::new(&request.description).size(12.0);
        ui.add(Label::new(text.color(TEXT_DIM)).wrap());
    }

    let remembered = request.remembered();
    let rules = request.remembered_rules();
    let mut decision = None;
    ui.horizontal_wrapped(|ui| {
        let allow = Button::text(tr!("Разрешить", "Allow"))
            .with_icon(icons::CHECK)
            .primary();
        if allow.show(ui).clicked() {
            decision = Some(Decision::Allow);
        }
        if remembered.is_empty() {
            return;
        }
        let (label, hint) = if !rules.is_empty() {
            let hint = trf!(
                "Больше не спрашивать в этом проекте: {}",
                "Don't ask again in this project: {}",
                rules.join(", ")
            );
            (tr!("Разрешать всегда", "Always allow"), hint)
        } else if remembered.iter().any(|s| s["mode"] == "acceptEdits") {
            let hint = tr!(
                "До конца разговора менять файлы без вопросов",
                "Edit files without asking until the end of the conversation"
            );
            (
                tr!("Разрешить все правки", "Allow all edits"),
                hint.to_string(),
            )
        } else {
            (
                tr!("Разрешать всегда", "Always allow"),
                tr!("Больше об этом не спрашивать", "Don't ask about this again").into(),
            )
        };
        if Button::text(label).outlined().hint(ui, &hint).clicked() {
            decision = Some(Decision::AllowAlways);
        }
    });
    ui.horizontal(|ui| {
        let hint = tr!(
            "Что сделать вместо этого? (необязательно)",
            "What to do instead? (optional)"
        );
        decision = decision
            .take()
            .or(decline(ui, pending, tr!("Отклонить", "Decline"), hint));
    });
    decision
}

fn plan(ui: &mut Ui, pending: &mut Pending) -> Option<Decision> {
    title(
        ui,
        tr!("План готов. Приступить?", "The plan is ready. Proceed?"),
    );
    let mut decision = None;
    ui.horizontal_wrapped(|ui| {
        let ask = Button::text(tr!("Принять", "Accept"))
            .with_icon(icons::CHECK)
            .primary();
        if ask
            .hint(
                ui,
                tr!("Спрашивать о каждой правке", "Ask about every edit"),
            )
            .clicked()
        {
            decision = Some(Decision::AcceptPlan("default"));
        }
        let edits = Button::text(tr!(
            "Принять и править без вопросов",
            "Accept and edit without asking"
        ))
        .outlined();
        let hint = tr!(
            "Менять файлы без вопросов, о командах спрашивать",
            "Edit files without asking, ask about commands"
        );
        if edits.hint(ui, hint).clicked() {
            decision = Some(Decision::AcceptPlan("acceptEdits"));
        }
    });
    ui.horizontal(|ui| {
        let hint = tr!(
            "Что изменить в плане? (необязательно)",
            "What to change in the plan? (optional)"
        );
        decision = decision
            .take()
            .or(decline(ui, pending, tr!("Отклонить", "Decline"), hint));
    });
    decision
}

fn questions(ui: &mut Ui, pending: &mut Pending, max_height: f32) -> Option<Decision> {
    let mut answers = std::mem::take(&mut pending.answers);
    ScrollArea::vertical()
        .max_height(max_height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let questions = pending.questions();
            for (index, (question, answer)) in questions.iter().zip(&mut answers).enumerate() {
                if index > 0 {
                    ui.add_space(6.0);
                }
                ui.push_id(index, |ui| choices(ui, question, answer));
            }
        });
    pending.answers = answers;
    let ready = pending.decision();
    let mut decision = None;
    ui.horizontal(|ui| {
        let send = Button::text(tr!("Ответить", "Answer"))
            .with_icon(icons::CHECK)
            .primary();
        if send.enabled(ready.is_some()).show(ui).clicked() {
            decision = ready;
        }
        if Button::text(tr!("Отклонить", "Decline"))
            .outlined()
            .hint(
                ui,
                tr!("Не отвечать и остановиться", "Don't answer and stop"),
            )
            .clicked()
        {
            decision = Some(Decision::Deny(String::new()));
        }
    });
    decision
}

fn choices(ui: &mut Ui, question: &Question, answer: &mut Answer) {
    ui.spacing_mut().item_spacing.y = 2.0;
    if !question.header.is_empty() {
        ui.label(RichText::new(question.header).size(11.0).color(TEXT_DIM));
    }
    title(ui, question.text);
    ui.add_space(2.0);
    for (index, (label, hint)) in question.options.iter().enumerate() {
        let chosen = answer.chosen.contains(&index);
        if option(ui, label, hint, chosen, question.several) {
            if question.several && chosen {
                answer.chosen.retain(|other| *other != index);
            } else if question.several {
                answer.chosen.push(index);
            } else {
                answer.chosen = vec![index];
                answer.own.clear();
            }
        }
    }
    ui.add_space(3.0);
    let own = TextEdit::singleline(&mut answer.own)
        .hint_text(tr!("Свой ответ", "Your own answer"))
        .margin(vec2(8.0, 5.0))
        .desired_width(f32::INFINITY);
    if ui.add(own).changed() && !question.several {
        answer.chosen.clear();
    }
}

/// A row with a round or a square mark. Returns whether it was clicked.
fn option(ui: &mut Ui, label: &str, hint: &str, chosen: bool, several: bool) -> bool {
    const LEFT: f32 = 32.0;
    let width = ui.available_width();
    let wrap = width - LEFT - 8.0;
    let layout = |text: &str, font, color| ui.painter().layout(text.into(), font, color, wrap);
    let title = layout(label, theme::sans(TEXT_SIZE), TEXT_BRIGHT);
    let hint = (!hint.is_empty()).then(|| layout(hint, theme::sans(11.5), TEXT_DIM));
    let height = title.size().y + hint.as_ref().map_or(0.0, |h| h.size().y + 1.0) + 10.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let role = if several {
        Role::CheckBox
    } else {
        Role::RadioButton
    };
    response.widget_info(|| WidgetInfo::selected(role, true, chosen, label));
    if response.hovered() || chosen {
        let fill = if chosen { BG_ACTIVE } else { BG_HOVER };
        ui.painter().rect_filled(rect, 5.0, fill);
    }
    let center = pos2(rect.left() + 16.0, rect.top() + 5.0 + title.size().y / 2.0);
    let stroke = Stroke::new(1.5, if chosen { ACCENT_HOVER } else { TEXT_DIM });
    if several {
        let mark = eframe::egui::Rect::from_center_size(center, vec2(14.0, 14.0));
        let inside = eframe::egui::StrokeKind::Inside;
        ui.painter().rect_stroke(mark, 3.0, stroke, inside);
        if chosen {
            draw_icon(ui.painter(), center, icons::CHECK, 11.0, TEXT_BRIGHT);
        }
    } else {
        ui.painter().circle_stroke(center, 6.5, stroke);
        if chosen {
            ui.painter().circle_filled(center, 3.5, ACCENT_HOVER);
        }
    }
    let at = pos2(rect.left() + LEFT, rect.top() + 5.0);
    let below = at + vec2(0.0, title.size().y + 1.0);
    ui.painter().galley(at, title, TEXT_BRIGHT);
    if let Some(hint) = hint {
        ui.painter().galley(below, hint, TEXT_DIM);
    }
    response.clicked()
}

/// A path as seen from the project folder, if it is inside.
pub fn relative<'a>(path: &'a str, project: &str) -> &'a str {
    match path.strip_prefix(project) {
        Some(rest) if !project.is_empty() && rest.starts_with(['/', '\\']) => &rest[1..],
        _ => path,
    }
}

/// Text in the console font on a dark background.
pub fn code(ui: &mut Ui, text: &str) {
    code_colored(ui, text, TEXT_BRIGHT);
}

pub fn code_colored(ui: &mut Ui, text: &str, color: eframe::egui::Color32) {
    let frame = Frame::new()
        .fill(BG_CODE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(6)
        .inner_margin(Margin::symmetric(10, 6));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        let text = RichText::new(text).font(theme::mono(11.5)).color(color);
        ui.add(Label::new(text).wrap().selectable(true));
    });
}
