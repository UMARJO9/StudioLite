//! Agents and commands at work in a chat: the line over the text box with the list of them, and
//! what an agent has done.

use eframe::egui::{CursorIcon, Rect, Role, ScrollArea, Sense, Ui, WidgetInfo, pos2, vec2};

use super::chat::pill_popup;
use super::chat_ask::relative;
use super::chat_items::{seconds, step_icon};
use super::theme::{self, *};
use super::viewer::with_spaces;
use super::widgets::*;
use super::{diff, icons, markdown};
use crate::model::Model;
use crate::model::chats::Task;
use crate::text::chat_protocol::{Item, ItemKind};
use crate::text::chat_steps::{plural, step};
use crate::text::chat_tasks::{self, ChatUsage, Kind, Usage};
use crate::text::limits::tokens;

const ROW: f32 = 46.0;
const STEP: f32 = 22.0;

fn icon(kind: Kind) -> char {
    match kind {
        Kind::Agent => icons::USER,
        Kind::Command => icons::SQUARE_TERMINAL,
        Kind::Other => icons::WRENCH,
    }
}

pub fn passed(task: &Task) -> String {
    seconds(task.started.elapsed().as_millis() as u64)
}

/// How much an agent has done and what it took: `12 шагов`, `45 тыс. токенов`.
pub fn notes(call: &Item) -> Vec<String> {
    let steps = call.steps.iter();
    let steps = steps.filter(|step| step.kind == ItemKind::Tool).count();
    let steps = (steps > 0).then(|| {
        plural(
            steps,
            tr!("шаг", "step"),
            tr!("шага", "steps"),
            tr!("шагов", "steps"),
        )
    });
    let used = call.usage.map(|usage| usage.total());
    let used = used.map(|count| trf!("{} токенов", "{} tokens", tokens(count)));
    steps.into_iter().chain(used).collect()
}

/// What the tokens of an agent, or of a chat, consist of.
pub fn explain(usage: &Usage) -> String {
    let count = |count: u64| with_spaces(count as usize);
    trf!(
        "Потрачено токенов: {}\n\n\
         Чтение из кеша: {} (стоит намного дешевле остальных)\n\
         Запись в кеш: {}\n\
         Новый ввод: {}\n\
         Ответы: {}",
        "Tokens used: {}\n\nRead from the cache: {} (much cheaper than the \
             rest)\nWritten to the cache: {}\nNew input: {}\nResponses: {}",
        count(usage.total()),
        count(usage.read),
        count(usage.written),
        count(usage.input),
        count(usage.output),
    )
}

/// The same for a whole chat.
pub fn explain_chat(usage: &ChatUsage) -> String {
    let all = explain(&usage.all);
    match usage.agents {
        0 => all,
        agents => trf!(
            "{all}\n\nИз них агенты: {}",
            "{all}\n\nOf these, agents: {}",
            with_spaces(agents as usize)
        ),
    }
}

/// The last thing an agent has done: `Чтение Cart.kt`.
fn last_step(call: &Item, project: &str) -> Option<String> {
    let mut steps = call.steps.iter().rev();
    let last = steps.find(|step| step.kind == ItemKind::Tool)?;
    let name = step(last.tool.as_deref().unwrap_or("")).1;
    Some(format!("{name} {}", relative(&last.text, project)))
}

/// `Работают: 2 агента, 1 команда`, with the list of them behind it.
pub fn show(ui: &mut Ui, model: &mut Model, id: &str) {
    let Some(rt) = model.chats.runtime(id) else {
        return;
    };
    let aside = || rt.tasks.iter().filter(|task| task.is_aside());
    if aside().next().is_none() {
        return;
    }
    let text = trf!(
        "Работают: {}",
        "Running: {}",
        chat_tasks::count(aside().map(|task| task.kind))
    );
    let width = ui.available_width();
    let galley = line(ui, &text, theme::sans(12.5), TEXT_BRIGHT, width - 60.0);
    let size = vec2(galley.size().x + 54.0, 26.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &text));
    let fill = if response.hovered() {
        BG_HOVER
    } else {
        BG_PANEL
    };
    ui.painter().rect_filled(rect, 7.0, fill);
    let y = rect.center().y;
    draw_spinner(ui, pos2(rect.left() + 14.0, y), 14.0, ACCENT);
    let end = draw_line(ui.painter(), rect.left() + 28.0, y, galley);
    let chevron = pos2(end + 13.0, y);
    draw_icon(ui.painter(), chevron, icons::CHEVRON_DOWN, 13.0, TEXT_DIM);
    ui.add_space(4.0);

    let response = response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tr!(
            "Что делают агенты и фоновые команды",
            "What the agents and background commands are doing"
        ));
    let mut stop = None;
    pill_popup(&response).show(|ui| {
        ui.set_width(400.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        menu_title(ui, tr!("Работают сейчас", "Running now"));
        let height = (aside().count() as f32 * ROW).min(ROW * 6.0);
        let scroll = ScrollArea::vertical()
            .max_height(height)
            .min_scrolled_height(height);
        scroll.show(ui, |ui| {
            for task in aside() {
                if row(ui, model, id, task) {
                    stop = Some(task.id.clone());
                }
            }
        });
    });
    if let Some(task) = stop {
        model.stop_chat_task(id, &task);
    }
}

/// Returns whether the task is to be stopped.
fn row(ui: &mut Ui, model: &Model, id: &str, task: &Task) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
    let project = model.project.path().unwrap_or("");
    let call = model.chats.call(id, &task.call);
    let doing = match call {
        _ if task.stopping => Some(tr!("Останавливается…", "Stopping…").to_string()),
        Some(call) if task.kind == Kind::Agent => last_step(call, project),
        Some(call) => Some(call.text.clone()),
        None => None,
    };
    let doing = doing.unwrap_or_else(|| task.doing.clone());
    // Which agent it is and what it has used come before what it does.
    let mut about = Vec::new();
    if let Some(call) = call.filter(|_| task.kind == Kind::Agent) {
        about.extend(call.agent.clone());
        about.extend(
            call.usage
                .map(|usage| trf!("{} токенов", "{} tokens", tokens(usage.total()))),
        );
    }
    let title = if task.title.is_empty() {
        &doing
    } else {
        &task.title
    };
    response.widget_info(|| WidgetInfo::labeled(Role::ListItem, true, title));
    let center = pos2(rect.left() + 18.0, rect.center().y);
    draw_icon(ui.painter(), center, icon(task.kind), 15.0, TEXT_DIM);
    let slot = Rect::from_center_size(pos2(rect.right() - 18.0, rect.center().y), vec2(24.0, 24.0));
    let button = Button::icon(icons::SQUARE, tr!("Остановить", "Stop"))
        .small()
        .color(RED)
        .enabled(!task.stopping);
    let name = format!("stop-{}", task.id);
    let stop = area(ui, &name, slot, |ui| {
        button.hint(ui, tr!("Остановить", "Stop")).clicked()
    });

    let time = line(ui, &passed(task), theme::sans(11.5), TEXT_DIM, 90.0);
    let right = slot.left() - 8.0 - time.size().x;
    draw_line(ui.painter(), right, rect.center().y, time);
    let left = rect.left() + 36.0;
    let width = right - left - 10.0;
    let title = line(ui, title, theme::sans(TEXT_SIZE), TEXT_BRIGHT, width);
    draw_line(ui.painter(), left, rect.center().y - 9.0, title);
    about.push(doing.clone());
    about.retain(|part| !part.is_empty());
    let doing = line(ui, &about.join(" · "), theme::sans(11.5), TEXT_DIM, width);
    draw_line(ui.painter(), left, rect.center().y + 9.0, doing);
    stop
}

/// What an agent has done, a line for each step.
pub fn steps(ui: &mut Ui, call: &Item, project: &str) {
    ui.spacing_mut().item_spacing.y = 0.0;
    for item in &call.steps {
        if item.kind != ItemKind::Tool {
            ui.add_space(4.0);
            ui.vertical(|ui| markdown::show(ui, &crate::text::markdown::parse(&item.text)));
            ui.add_space(4.0);
            continue;
        }
        let size = vec2(ui.available_width(), STEP);
        let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
        let (kind, name) = step(item.tool.as_deref().unwrap_or(""));
        let name = &match &item.agent {
            Some(agent) => format!("{name} · {agent}"),
            None => name.to_string(),
        };
        let text = relative(&item.text, project);
        let label = format!("{name} {text}");
        response.widget_info(|| WidgetInfo::labeled(Role::ListItem, true, &label));
        if !ui.is_rect_visible(rect) {
            continue;
        }
        let y = rect.center().y;
        let color = if item.failed { RED } else { TEXT_DIM };
        let center = pos2(rect.left() + 8.0, y);
        draw_icon(ui.painter(), center, step_icon(kind), 12.0, color);
        let mut right = rect.right();
        if let Some(changes) = &item.diff {
            right = diff::counts(ui, right, y, changes);
        }
        // An agent may send others.
        let notes = notes(item).join(" · ");
        if !notes.is_empty() {
            let notes = line(ui, &notes, theme::sans(11.0), TEXT_DIM, rect.width() * 0.4);
            right -= notes.size().x;
            draw_line(ui.painter(), right, y, notes);
            right -= 8.0;
        }
        let left = rect.left() + 22.0;
        let color = if item.failed { RED } else { TEXT };
        let name = line(ui, name, theme::sans(12.0), color, right - left);
        let left = draw_line(ui.painter(), left, y, name) + 6.0;
        let text = line(ui, text, theme::mono(11.5), TEXT_DIM, right - left - 6.0);
        draw_line(ui.painter(), left, y, text);
        if let Some(result) = item.result.as_deref().filter(|text| !text.is_empty()) {
            response.on_hover_text(result);
        }
    }
}
