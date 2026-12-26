//! Unit tests: how far they have come, which have passed and why the others have not.

use std::ops::Range;
use std::time::Duration;

use eframe::egui::{
    Align, Color32, Id, Layout, Rect, Role, ScrollArea, Sense, Stroke, TextFormat, Ui, WidgetInfo,
    pos2, text::LayoutJob, vec2,
};

use super::icons;
use super::lines::{Actions, LineView, Lines, Selection};
use super::theme::{self, *};
use super::widgets::*;
use crate::model::Model;
use crate::model::tasks::Outcome;
use crate::model::unit_tests::{Scope, Show};
use crate::text::build_progress::describe;
use crate::text::chat_steps::plural;
use crate::text::logcat;
use crate::text::test_run::{Class, Status, Test};
use crate::text::time;

const HEADER: f32 = 92.0;
const BAR: f32 = 34.0;
const BROKEN: f32 = 32.0;
const ROW: f32 = 26.0;
/// Above the trace of a failure.
const ABOUT: f32 = 62.0;
/// Narrower than this the details are below the list and not beside it.
const BESIDE: f32 = 760.0;
const FONT: f32 = 12.0;

#[derive(Default)]
pub struct UnitTestsView {
    selection: Selection,
    /// What the selection is in.
    shown: Option<(usize, usize)>,
    /// They were running the last time.
    running: bool,
}

#[derive(Clone, Copy)]
enum Row {
    Class(usize),
    Test(usize, usize),
}

fn look(status: Status) -> (char, Color32, &'static str) {
    match status {
        Status::Running => (icons::PLAY, ACCENT, tr!("выполняется", "running")),
        Status::Passed => (icons::CIRCLE_CHECK, GREEN, tr!("прошёл", "passed")),
        Status::Failed => (icons::CIRCLE_X, RED, tr!("не прошёл", "failed")),
        Status::Skipped => (icons::BAN, YELLOW, tr!("пропущен", "skipped")),
        Status::Interrupted => (icons::BAN, TEXT_DIM, tr!("прерван", "interrupted")),
    }
}

fn scope_title(model: &Model) -> String {
    match &model.unit_tests.scope {
        Some(Scope::Module(name)) => name.clone(),
        _ => tr!("весь проект", "whole project").into(),
    }
}

/// `1:05`
fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn header(ui: &mut Ui, model: &Model) {
    let tests = &model.unit_tests;
    let run = &tests.run;
    let rect = ui.max_rect();
    let inner = rect.shrink2(vec2(14.0, 0.0));
    let (top, middle, bottom) = (rect.top() + 22.0, rect.top() + 48.0, rect.top() + 73.0);
    let mark = pos2(inner.left() + 10.0, top);
    let left = inner.left() + 30.0;
    let track = Rect::from_x_y_ranges(inner.x_range(), middle - 5.0..=middle + 5.0);
    ui.painter().rect_filled(track, 5.0, BG_INPUT);
    let id = ui.scope_id().with("share");
    let part = |from: f32, to: f32, color: Color32| {
        let at = |share: f32| track.left() + track.width() * share.clamp(0.0, 1.0);
        let part = Rect::from_x_y_ranges(at(from)..=at(to), track.y_range());
        if part.width() > 0.5 {
            ui.painter().rect_filled(part, 5.0, color);
        }
    };

    let passed_time;
    let (big, color, detail);
    let word;
    if tests.running {
        // The seconds go on without any news.
        ui.ctx().request_repaint_after(Duration::from_millis(500));
        draw_spinner(ui, mark, 18.0, ACCENT);
        word = String::new();
        let started = model.tasks.running.as_ref().map(|task| task.started);
        passed_time = clock(started.map_or(0, |at| at.elapsed().as_secs()));
        color = if run.failed > 0 { RED } else { TEXT_BRIGHT };
        big = match run.percent().filter(|_| !run.is_empty()) {
            Some(percent) => format!("{percent} %"),
            None => String::new(),
        };
        let stopping = model.tasks.running.as_ref().is_some_and(|t| t.stopping);
        let now = run.classes.iter().rev().find_map(|class| {
            let mut tests = class.tests.iter();
            let test = tests.find(|test| test.status == Status::Running)?;
            Some(format!("{} › {}", class.parts().1, test.title))
        });
        let progress = &model.tasks.progress;
        detail = match now {
            _ if stopping => tr!("Останавливается…", "Stopping…").into(),
            Some(now) => now,
            None if progress.task.is_empty() => match progress.preparing {
                "" => tr!("Начинает…", "Starting…").into(),
                preparing => format!("{preparing}…"),
            },
            None => match describe(&progress.task) {
                Some(what) => format!("{what} · {}", progress.task),
                None => progress.task.clone(),
            },
        };
    } else if let Some((outcome, ms)) = tests.ended {
        let (icon, tint, text) = match outcome {
            Outcome::Success if run.done() == 0 => {
                (icons::INFO, YELLOW, tr!("тестов нет", "no tests"))
            }
            Outcome::Success => (icons::CIRCLE_CHECK, GREEN, tr!("всё прошло", "all passed")),
            Outcome::Cancelled => (icons::BAN, YELLOW, tr!("остановлено", "stopped")),
            _ if run.failed > 0 => (
                icons::CIRCLE_X,
                RED,
                tr!("есть ошибки", "there are failures"),
            ),
            _ => (icons::CIRCLE_X, RED, tr!("ошибка сборки", "build error")),
        };
        draw_icon(ui.painter(), mark, icon, 18.0, tint);
        word = format!(" — {text}");
        color = tint;
        passed_time = time::duration(ms);
        big = match run.done() {
            0 => String::new(),
            done => format!("{}/{done}", run.passed),
        };
        detail = String::new();
    } else {
        return;
    }

    // Its parts are what has passed, failed and been skipped.
    let total = match tests.running {
        true => run.total().unwrap_or(run.done() + run.running),
        false => run.done(),
    };
    if tests.running && run.is_empty() {
        // Still being compiled, and nobody knows for how long: a piece runs along the track.
        let at = (ui.input(|i| i.time) as f32 * 0.6).fract() * 1.3 - 0.3;
        part(at.max(0.0), (at + 0.3).min(1.0), ACCENT);
        ui.ctx().request_repaint();
        // The parts grow from here.
        for place in 0..3 {
            ui.ctx().animate_value_with_time(id.with(place), 0.0, 0.0);
        }
    } else if total > 0 {
        let counts = [
            (run.failed, RED),
            (run.skipped, YELLOW),
            (run.passed, GREEN),
        ];
        // From the longest to the shortest, so that each has round ends.
        let mut upto = run.done();
        for (place, (count, tint)) in counts.into_iter().rev().enumerate().collect::<Vec<_>>() {
            let share = upto as f32 / total as f32;
            let share = ui
                .ctx()
                .animate_value_with_time(id.with(place), share, 0.25);
            if count > 0 {
                part(0.0, share, tint);
            }
            upto -= count;
        }
    }

    let name = tr!("Тесты", "Tests");
    let scope = match tests.part {
        true => tr!("выбранные", "the chosen ones").to_string(),
        false => scope_title(model),
    };
    let title = format!("{name}: {scope}{word}");
    ui.interact(rect, id, Sense::hover()).widget_info(|| {
        let text = format!("{title} {big}");
        WidgetInfo::labeled(Role::ProgressIndicator, true, text.trim())
    });
    let big = line(ui, &big, theme::bold(22.0), color, 160.0);
    let edge = inner.right() - big.size().x;
    draw_line(ui.painter(), edge, top, big);
    let title = line(
        ui,
        &title,
        theme::bold(15.0),
        TEXT_BRIGHT,
        edge - left - 12.0,
    );
    draw_line(ui.painter(), left, top, title);

    // Below: how many of each, what is running and the time.
    let time = line(ui, &passed_time, theme::sans(12.0), TEXT_DIM, 120.0);
    let edge = inner.right() - time.size().x;
    draw_line(ui.painter(), edge, bottom, time);
    let mut at = inner.left();
    for (count, icon, tint) in [
        (run.passed, icons::CIRCLE_CHECK, GREEN),
        (run.failed, icons::CIRCLE_X, RED),
        (run.skipped, icons::BAN, YELLOW),
    ] {
        if count > 0 {
            draw_icon(ui.painter(), pos2(at + 7.0, bottom), icon, 14.0, tint);
            let count = line(ui, &count.to_string(), theme::bold(13.0), tint, 80.0);
            at = draw_line(ui.painter(), at + 18.0, bottom, count) + 14.0;
        }
    }
    let mut text = detail;
    if tests.running && !run.is_empty() {
        let done = run.done();
        let of = match run.total() {
            Some(total) => trf!("{done} из {total}", "{done} of {total}"),
            None => done.to_string(),
        };
        text = format!("{of} · {text}");
    } else if !tests.running && run.done() > 0 {
        text = plural(
            run.done(),
            tr!("тест", "test"),
            tr!("теста", "tests"),
            tr!("тестов", "tests"),
        );
    }
    let text = line(ui, &text, theme::sans(12.0), TEXT, edge - at - 12.0);
    draw_line(ui.painter(), at, bottom, text);
}

fn bar(ui: &mut Ui, model: &mut Model) {
    let rect = ui.max_rect();
    ui.painter()
        .hline(rect.x_range(), rect.top() + 0.5, (1.0, BORDER));
    ui.painter()
        .hline(rect.x_range(), rect.bottom() - 0.5, (1.0, BORDER));
    let running = model.unit_tests.running;
    let narrow = rect.width() < 620.0;
    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
        ui.add_space(10.0);
        ui.spacing_mut().item_spacing.x = 4.0;
        if running {
            let stopping = model.tasks.running.as_ref().is_some_and(|t| t.stopping);
            let title = tr!("Остановить тесты", "Stop the tests");
            let stop = Button::icon(icons::SQUARE, title).small().color(RED);
            if stop.enabled(!stopping).hint(ui, title).clicked() {
                model.stop_task();
            }
        } else {
            let blocked = model.task_blocked(crate::model::tasks::TaskKind::Tests);
            let again = Button::text(tr!("Запустить снова", "Run again"))
                .compact(narrow)
                .with_icon(icons::PLAY)
                .small()
                .outlined()
                .enabled(blocked.is_none());
            let scope = scope_title(model);
            let hint = trf!("Запустить все тесты: {scope}", "Run all tests: {scope}");
            if again.hint(ui, blocked.as_ref().unwrap_or(&hint)).clicked() {
                model.run_tests_again();
            }
            if model.unit_tests.run.failed > 0 {
                let failed = Button::text(tr!("Только упавшие", "Failed only"))
                    .compact(narrow)
                    .with_icon(icons::ROTATE_CCW)
                    .small()
                    .outlined()
                    .enabled(blocked.is_none());
                let hint = tr!(
                    "Запустить ещё раз только те, что не прошли",
                    "Run again only those that have failed"
                );
                if failed
                    .hint(ui, blocked.as_deref().unwrap_or(hint))
                    .clicked()
                {
                    model.run_failed_tests();
                }
            }
        }
        divider(ui);
        let run = &model.unit_tests.run;
        let mut show = model.unit_tests.show;
        for (kind, name, count, tint) in [
            (Show::All, tr!("Все", "All"), run.done() + run.running, None),
            (Show::Failed, tr!("Упали", "Failed"), run.failed, Some(RED)),
            (
                Show::Passed,
                tr!("Прошли", "Passed"),
                run.passed,
                Some(GREEN),
            ),
            (
                Show::Skipped,
                tr!("Пропущены", "Skipped"),
                run.skipped,
                Some(YELLOW),
            ),
        ] {
            let count = count.to_string();
            let button = Button::text(name).detail(&count).dot(tint).small();
            if button.on(show == kind).show(ui).clicked() {
                show = kind;
            }
        }
        model.unit_tests.show = show;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(10.0);
            if ui.available_width() < 60.0 {
                return;
            }
            let output = tr!("Вывод Gradle", "Gradle output");
            let output = Button::icon(icons::SQUARE_TERMINAL, output).small();
            let hint = tr!("Показать вывод Gradle", "Show the output of Gradle");
            if output.hint(ui, hint).clicked() {
                model.viewer.show_build();
            }
            let tests = &mut model.unit_tests;
            let all = tests.run.classes.len();
            let folded = !tests.folded.is_empty();
            let (icon, name) = match folded {
                true => (
                    icons::CHEVRONS_UP_DOWN,
                    tr!("Развернуть все классы", "Unfold all classes"),
                ),
                false => (
                    icons::CHEVRONS_DOWN_UP,
                    tr!("Свернуть все классы", "Fold all classes"),
                ),
            };
            let fold = Button::icon(icon, name).small().enabled(all > 0);
            if fold.hint(ui, name).clicked() {
                tests.folded.clear();
                for class in 0..if folded { 0 } else { all } {
                    tests.fold(class, true);
                }
            }
        });
    });
}

fn divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(9.0, 16.0), Sense::hover());
    ui.painter()
        .vline(rect.center().x, rect.y_range(), (1.0, BORDER_STRONG));
}

fn rows(model: &Model) -> Vec<Row> {
    let tests = &model.unit_tests;
    let mut rows = Vec::new();
    for at in tests.order() {
        let class = &tests.run.classes[at];
        let mut held = (0..class.tests.len())
            .filter(|test| tests.show.holds(class.tests[*test].status))
            .peekable();
        if held.peek().is_none() {
            continue;
        }
        rows.push(Row::Class(at));
        if !tests.is_folded(class) {
            rows.extend(held.map(|test| Row::Test(at, test)));
        }
    }
    rows
}

/// A small button at the right of a row, there only while the pointer is over the row.
fn run_button(ui: &Ui, rect: Rect, id: Id, model: &Model, name: &str) -> bool {
    if model.tasks.running.is_some() || !ui.rect_contains_pointer(rect) {
        return false;
    }
    let place =
        Rect::from_center_size(pos2(rect.right() - 18.0, rect.center().y), vec2(20.0, 20.0));
    let response = ui.interact(place, id.with("run"), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    if response.hovered() {
        ui.painter().rect_filled(place, 4.0, BG_INPUT);
    }
    draw_icon(ui.painter(), place.center(), icons::PLAY, 13.0, GREEN);
    response.on_hover_text(name).clicked()
}

fn class_row(ui: &mut Ui, model: &Model, at: usize, todo: &mut Action) {
    let class = &model.unit_tests.run.classes[at];
    let folded = model.unit_tests.is_folded(class);
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    let (package, name) = class.parts();
    let name = name.replace('$', " › ");
    response.widget_info(|| WidgetInfo::selected(Role::TreeItem, true, !folded, &name));
    if response.contains_pointer() {
        ui.painter().rect_filled(rect, 0.0, BG_HOVER);
    }
    let y = rect.center().y;
    let arrow = if folded {
        icons::CHEVRON_RIGHT
    } else {
        icons::CHEVRON_DOWN
    };
    let painter = ui.painter().clone();
    draw_icon(&painter, pos2(rect.left() + 16.0, y), arrow, 13.0, TEXT_DIM);
    let status = class.status();
    let (icon, tint, _) = look(status);
    let running = status == Status::Running;
    let mark = pos2(rect.left() + 34.0, y);
    icon_or_spinner(ui, mark, icon, 14.0, tint, running);

    let hovered = ui.rect_contains_pointer(rect) && model.tasks.running.is_none();
    let right = rect.right() - if hovered { 34.0 } else { 12.0 };
    let counted = format!(
        "{}/{} · {}",
        class.count(Status::Passed),
        class.tests.len(),
        time::duration(class.ms())
    );
    let counted = line(ui, &counted, theme::sans(11.5), TEXT_DIM, 140.0);
    let edge = right - counted.size().x;
    draw_line(&painter, edge, y, counted);
    let left = rect.left() + 48.0;
    let name = line(
        ui,
        &name,
        theme::bold(13.0),
        TEXT_BRIGHT,
        edge - left - 10.0,
    );
    let end = draw_line(&painter, left, y, name) + 8.0;
    // Where it is: the module only if there are several.
    let modules = &model.unit_tests.run.classes;
    let several = modules.iter().any(|c| c.module() != class.module());
    let place = match several {
        true => format!("{} · {package}", class.module()),
        false => package.to_string(),
    };
    let place = line(ui, &place, theme::sans(11.5), TEXT_DIM, edge - end - 10.0);
    draw_line(&painter, end, y, place);

    let title = tr!("Запустить тесты класса", "Run the tests of the class");
    if run_button(ui, rect, response.id, model, title) {
        *todo = action(move |model| model.run_one_test(at, None));
    } else if response.clicked() {
        *todo = action(move |model| model.unit_tests.fold(at, !folded));
    }
}

fn test_row(ui: &mut Ui, model: &Model, (at, number): (usize, usize), todo: &mut Action) {
    let test = &model.unit_tests.run.classes[at].tests[number];
    let selected = model.unit_tests.selected == Some((at, number));
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    let (icon, tint, word) = look(test.status);
    response.widget_info(|| {
        let name = format!("{}, {word}", test.title);
        WidgetInfo::selected(Role::TreeItem, true, selected, name)
    });
    if selected {
        ui.painter().rect_filled(rect, 0.0, BG_ACTIVE);
    } else if response.contains_pointer() {
        ui.painter().rect_filled(rect, 0.0, BG_HOVER);
    }
    let y = rect.center().y;
    let running = test.status == Status::Running;
    let mark = pos2(rect.left() + 56.0, y);
    icon_or_spinner(ui, mark, icon, 14.0, tint, running);
    let hovered = ui.rect_contains_pointer(rect) && model.tasks.running.is_none();
    let right = rect.right() - if hovered { 34.0 } else { 12.0 };
    let spent = match test.status {
        Status::Passed | Status::Failed => time::duration(test.ms),
        _ => word.to_string(),
    };
    let spent = line(ui, &spent, theme::sans(11.5), TEXT_DIM, 120.0);
    let edge = right - spent.size().x;
    draw_line(ui.painter(), edge, y, spent);
    let left = rect.left() + 70.0;
    let color = if test.status == Status::Failed {
        RED
    } else {
        TEXT
    };
    let title = line(
        ui,
        &test.title,
        theme::sans(13.0),
        color,
        edge - left - 10.0,
    );
    draw_line(ui.painter(), left, y, title);

    let title = tr!("Запустить этот тест", "Run this test");
    if run_button(ui, rect, response.id, model, title) {
        *todo = action(move |model| model.run_one_test(at, Some(number)));
    } else if response.double_clicked() {
        *todo = action(move |model| model.open_test(at, Some(number)));
    } else if response.clicked() {
        *todo = action(move |model| model.unit_tests.selected = Some((at, number)));
    }
}

/// What a test has failed with.
struct Trace<'a> {
    lines: Vec<&'a str>,
    /// The part of each line that leads to the project's code.
    places: Vec<Option<logcat::Place>>,
}

impl<'a> Trace<'a> {
    fn new(model: &Model, test: &'a Test) -> Self {
        let lines: Vec<&str> = test.trace.trim_end().lines().collect();
        let own = |line: &&str| logcat::place(line).filter(|p| model.log_file(p).is_some());
        let places = lines.iter().map(own).collect();
        Self { lines, places }
    }

    fn link(&self, line: usize) -> Option<Range<usize>> {
        // Bytes in the place, characters here.
        let range = &self.places[line].as_ref()?.range;
        let chars = |end: usize| self.lines[line][..end].chars().count();
        Some(chars(range.start)..chars(range.end))
    }
}

impl Lines for Trace<'_> {
    fn count(&self) -> usize {
        self.lines.len()
    }

    fn text(&self, line: usize) -> &str {
        self.lines[line]
    }

    fn layout(&self, line: usize) -> LayoutJob {
        let text = self.lines[line];
        let format = |color| TextFormat::simple(theme::mono(FONT), color);
        let mut job = LayoutJob::default();
        job.wrap.max_width = f32::INFINITY;
        if let Some(place) = &self.places[line] {
            let Range { start, end } = place.range;
            let mut link = format(BLUE);
            link.underline = Stroke::new(1.0, BLUE);
            job.append(&text[..start], 0.0, format(TEXT_BRIGHT));
            job.append(&text[start..end], 0.0, link);
            job.append(&text[end..], 0.0, format(TEXT_BRIGHT));
        } else {
            // The calls inside libraries matter less than what is said.
            let trimmed = text.trim_start();
            let call = trimmed.starts_with("at ") || trimmed.starts_with("... ");
            job.append(text, 0.0, format(if call { TEXT_DIM } else { RED }));
        }
        job
    }

    fn longest(&self) -> usize {
        let lengths = self.lines.iter().map(|line| line.chars().count());
        lengths.max().unwrap_or(0)
    }
}

impl UnitTestsView {
    pub fn show(&mut self, ui: &mut Ui, model: &mut Model) {
        let tests = &model.unit_tests;
        let running = tests.running;
        let ended = std::mem::replace(&mut self.running, running) && !running;
        if !running && tests.ended.is_none() {
            let text = tr!("Тесты ещё не запускались.", "No tests have been run yet.");
            return empty_state(ui, text, |ui| {
                ui.add_space(8.0);
                let blocked = model.task_blocked(crate::model::tasks::TaskKind::Tests);
                let run = Button::text(tr!("Запустить тесты", "Run the tests"))
                    .with_icon(icons::PLAY)
                    .primary()
                    .enabled(blocked.is_none());
                if run.hint(ui, blocked.as_deref().unwrap_or("")).clicked() {
                    model.run_tests_again();
                }
            });
        }
        let full = ui.max_rect();
        let top = full.with_max_y(full.top() + HEADER);
        area(ui, "tests-header", top, |ui| header(ui, model));
        let strip = Rect::from_min_size(top.left_bottom(), vec2(full.width(), BAR));
        area(ui, "tests-bar", strip, |ui| bar(ui, model));
        let mut body = full.with_min_y(strip.bottom());
        if !model.unit_tests.broken.is_empty() && !model.unit_tests.run.is_empty() {
            let rect = body.with_max_y(body.top() + BROKEN);
            body.min.y = rect.bottom();
            area(ui, "tests-broken", rect, |ui| broken(ui, model));
        }

        if self.shown != model.unit_tests.selected {
            self.shown = model.unit_tests.selected;
            self.selection = Selection::default();
        }
        let mut list = body;
        if model.unit_tests.chosen().is_some() {
            let details = if body.width() >= BESIDE {
                let middle = body.left() + (body.width() * 0.46).round();
                list.max.x = middle;
                ui.painter().vline(middle, body.y_range(), (1.0, BORDER));
                body.with_min_x(middle + 1.0)
            } else {
                let middle = body.top() + (body.height() * 0.5).round();
                list.max.y = middle;
                ui.painter().hline(body.x_range(), middle, (1.0, BORDER));
                body.with_min_y(middle + 1.0)
            };
            area(ui, "tests-details", details, |ui| self.details(ui, model));
        }
        area(ui, "tests-list", list, |ui| self.list(ui, model, ended));
    }

    fn list(&self, ui: &mut Ui, model: &mut Model, ended: bool) {
        let rows = rows(model);
        if rows.is_empty() {
            return nothing(ui, model);
        }
        let mut todo: Action = None;
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut scroll = ScrollArea::vertical()
            .id_salt("tests")
            .auto_shrink(false)
            // The new ones are at the end while they run.
            .stick_to_bottom(model.unit_tests.running);
        if ended {
            // And then the failed ones are at the top.
            scroll = scroll.vertical_scroll_offset(0.0);
        }
        scroll.show_rows(ui, ROW, rows.len(), |ui, range| {
            for row in &rows[range] {
                match *row {
                    Row::Class(at) => class_row(ui, model, at, &mut todo),
                    Row::Test(class, test) => test_row(ui, model, (class, test), &mut todo),
                }
            }
        });
        if let Some(todo) = todo {
            todo(model);
        }
    }

    fn details(&mut self, ui: &mut Ui, model: &mut Model) {
        let mut todo: Action = None;
        {
            let model = &*model;
            let (Some((class, test)), Some((at, number))) =
                (model.unit_tests.chosen(), model.unit_tests.selected)
            else {
                return;
            };
            let full = ui.max_rect();
            let top = full.with_max_y(full.top() + ABOUT);
            area(ui, "tests-about", top, |ui| {
                about(ui, model, class, test, (at, number), &mut todo)
            });
            ui.painter()
                .hline(top.x_range(), top.bottom() - 0.5, (1.0, BORDER));
            let body = full.with_min_y(top.bottom());
            area(ui, "tests-trace", body, |ui| {
                if test.trace.is_empty() {
                    let text = match test.status {
                        Status::Running => tr!("Тест выполняется.", "The test is running."),
                        Status::Passed => tr!("Тест прошёл.", "The test has passed."),
                        Status::Skipped => tr!("Тест пропущен.", "The test was skipped."),
                        Status::Failed => tr!(
                            "Причина не сообщается, посмотрите вывод Gradle.",
                            "The cause is not told, see the output of Gradle."
                        ),
                        Status::Interrupted => tr!(
                            "Тест не успел закончиться.",
                            "The test did not have time to end."
                        ),
                    };
                    return empty_state(ui, text, |_| {});
                }
                let trace = Trace::new(model, test);
                let next = std::cell::RefCell::new(None);
                let link = |line: usize| trace.link(line);
                let follow = |line: usize| {
                    if let Some(place) = trace.places[line].clone() {
                        *next.borrow_mut() = action(move |model| model.open_log_place(&place));
                    }
                };
                let view = LineView {
                    id: Id::unique("test-trace"),
                    name: tr!("Причина", "Cause"),
                    row_height: 18.0,
                    font_size: FONT,
                    numbers: false,
                    follow: false,
                    scroll_to_end: false,
                    scroll_to: None,
                    side: None,
                    actions: Some(Actions {
                        link: &link,
                        follow: &follow,
                        menu: &|_, _| {},
                    }),
                };
                view.show(ui, &trace, &mut self.selection);
                if let Some(next) = next.take() {
                    todo = Some(next);
                }
            });
        }
        if let Some(todo) = todo {
            todo(model);
        }
    }
}

/// The name of the chosen test and what can be done with it.
fn about(
    ui: &mut Ui,
    model: &Model,
    class: &Class,
    test: &Test,
    (at, number): (usize, usize),
    todo: &mut Action,
) {
    let rect = ui.max_rect();
    let (icon, tint, word) = look(test.status);
    let first = rect.top() + 18.0;
    let running = test.status == Status::Running;
    icon_or_spinner(
        ui,
        pos2(rect.left() + 20.0, first),
        icon,
        15.0,
        tint,
        running,
    );
    let spent = match test.status {
        Status::Passed | Status::Failed => format!("{word}, {}", time::duration(test.ms)),
        _ => word.to_string(),
    };
    let spent = line(ui, &spent, theme::sans(12.0), tint, 160.0);
    let edge = rect.right() - 12.0 - spent.size().x;
    draw_line(ui.painter(), edge, first, spent);
    let left = rect.left() + 36.0;
    let title = format!("{} › {}", class.parts().1.replace('$', " › "), test.title);
    let title = line(
        ui,
        &title,
        theme::bold(13.0),
        TEXT_BRIGHT,
        edge - left - 10.0,
    );
    draw_line(ui.painter(), left, first, title);

    let buttons = rect.with_min_y(rect.top() + 32.0).shrink2(vec2(10.0, 0.0));
    let narrow = rect.width() < 430.0;
    area(ui, "tests-buttons", buttons, |ui| {
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let place = model.failure_place(test);
            let text = place
                .as_ref()
                .map(|place| format!("{}:{}", place.file, place.line));
            let text = text
                .as_deref()
                .unwrap_or(tr!("Открыть код", "Open the code"));
            let open = Button::text(text).with_icon(icons::FILE_TEXT).small();
            let hint = match place {
                Some(_) => tr!(
                    "Открыть место, где тест не прошёл",
                    "Open the place where the test has failed"
                ),
                None => tr!("Открыть код теста", "Open the code of the test"),
            };
            if open.outlined().max_text(190.0).hint(ui, hint).clicked() {
                *todo = action(move |model| match &place {
                    Some(place) => model.open_log_place(place),
                    None => model.open_test(at, Some(number)),
                });
            }
            let title = tr!("Запустить этот тест", "Run this test");
            let run = Button::icon(icons::PLAY, title).small().outlined();
            let run = run.enabled(model.tasks.running.is_none());
            if run.hint(ui, title).clicked() {
                *todo = action(move |model| model.run_one_test(at, Some(number)));
            }
            if test.status == Status::Failed {
                let ask = Button::text(tr!("Спросить в чате", "Ask in the chat"))
                    .compact(narrow)
                    .with_icon(icons::MESSAGE_SQUARE)
                    .small()
                    .outlined();
                let hint = tr!(
                    "Новый чат с этой ошибкой; отправите сами",
                    "A new chat with this error; you send it yourself"
                );
                if ask.hint(ui, hint).clicked() {
                    *todo = action(|model| model.ask_about_test());
                }
            }
        });
    });
}

/// Says that the list is not all: some modules have not been built.
fn broken(ui: &mut Ui, model: &mut Model) {
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, BG_ERROR_LINE);
    ui.painter()
        .hline(rect.x_range(), rect.bottom() - 0.5, (1.0, BORDER));
    let y = rect.center().y;
    let mark = pos2(rect.left() + 20.0, y);
    draw_icon(ui.painter(), mark, icons::TRIANGLE_ALERT, 14.0, RED);
    let mut edge = rect.right();
    area(
        ui,
        "tests-broken-button",
        rect.shrink2(vec2(10.0, 0.0)),
        |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let show = Button::text(tr!("Показать вывод", "Show the output"));
                if show.small().outlined().show(ui).clicked() {
                    model.viewer.show_build();
                }
                edge = ui.cursor().right();
            });
        },
    );
    let tasks = model.unit_tests.broken.join(", ");
    let text = trf!(
        "Протестировано не всё, не удалось собрать: {tasks}",
        "Not everything was tested, could not build: {tasks}"
    );
    let left = rect.left() + 36.0;
    let area = rect.with_min_x(left).with_max_x(edge);
    let response = ui.interact(area, ui.scope_id().with("text"), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Alert, true, &text));
    let shown = line(ui, &text, theme::sans(12.0), TEXT_BRIGHT, edge - left - 8.0);
    draw_line(ui.painter(), left, y, shown);
    response.on_hover_text(text);
}

/// Why the list is empty.
fn nothing(ui: &mut Ui, model: &mut Model) {
    let tests = &model.unit_tests;
    if tests.running {
        let text = if tests.run.is_empty() {
            tr!(
                "Gradle собирает код. Тесты появятся здесь по мере выполнения.",
                "Gradle is building the code. Tests will appear here as they run."
            )
        } else {
            tr!("Таких тестов пока нет.", "No such tests yet.")
        };
        return empty_state(ui, text, |_| {});
    }
    if !tests.run.is_empty() {
        return empty_state(ui, tr!("Таких тестов нет.", "No such tests."), |_| {});
    }
    let text = match tests.ended {
        Some((Outcome::Success, _)) => tr!(
            "Gradle закончил, но ни один тест не выполнялся. Скорее всего, их здесь нет.",
            "Gradle has finished, but no test was run. Most likely there are none here."
        ),
        Some((Outcome::Cancelled, _)) => tr!(
            "Остановлено до первого теста.",
            "Stopped before the first test."
        ),
        _ => tr!(
            "До тестов дело не дошло: сборка не удалась. Причина — в выводе Gradle.",
            "It did not come to the tests: the build has failed. The cause is in the output \
             of Gradle."
        ),
    };
    empty_state(ui, text, |ui| {
        ui.add_space(8.0);
        let show = Button::text(tr!("Показать вывод", "Show the output"))
            .with_icon(icons::SQUARE_TERMINAL)
            .outlined();
        if show.show(ui).clicked() {
            model.viewer.show_build();
        }
    });
}
