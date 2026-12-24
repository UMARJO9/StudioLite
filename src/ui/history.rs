//! The tab with the graph: commits of all branches or of one, and what a commit has changed.

use std::collections::HashSet;

use eframe::egui::{
    Align, Id, Label, Layout, Popup, Rect, RichText, Role, ScrollArea, Sense, Ui, WidgetInfo, pos2,
    vec2,
};

use super::graph::{self, Choice};
use super::icons;
use super::theme::{self, *};
use super::viewer::with_spaces;
use super::widgets::*;
use crate::backend::git::GitStatusKind;
use crate::model::Model;
use crate::model::git::{Changes, Git};
use crate::text::git_changes::{ChangedFile, Row};
use crate::text::time;

const BAR: f32 = 38.0;
const ROW: f32 = 23.0;
const INDENT: f32 = 14.0;
const LIST_MIN: f32 = 200.0;

pub struct HistoryView {
    /// The part of the width the commits take.
    share: f32,
    /// Closed folders of the commit in `commit`.
    closed: HashSet<String>,
    commit: String,
}

impl Default for HistoryView {
    fn default() -> Self {
        Self {
            share: 0.55,
            closed: HashSet::new(),
            commit: String::new(),
        }
    }
}

/// Local and remote branches as rows of a menu. Returns the full name of the clicked one.
pub fn branches(ui: &mut Ui, git: &Git, shown: Option<&str>) -> Option<String> {
    let mut chosen = None;
    let rows = git.branches.len() as f32 * 26.0 + 60.0;
    let height = rows.min(ui.ctx().content_rect().height() * 0.5);
    let now = time::now_ms() / 1000;
    // Otherwise the menu cuts the list short, for it does not know its height in advance.
    let area = ScrollArea::vertical()
        .max_height(height)
        .min_scrolled_height(height);
    area.show(ui, |ui| {
        for (title, remote) in [("Локальные", false), ("Удалённые", true)] {
            let group = || git.branches.iter().filter(|b| b.remote == remote);
            menu_title(ui, &format!("{title}: {}", group().count()));
            for branch in group() {
                let size = vec2(ui.available_width(), 26.0);
                let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                let checked = shown == Some(&branch.full);
                response.widget_info(|| {
                    WidgetInfo::selected(Role::MenuItem, true, checked, &branch.name)
                });
                if checked || response.hovered() || response.has_focus() {
                    ui.painter().rect_filled(rect, 5.0, BG_ACTIVE);
                }
                let y = rect.center().y;
                let color = match remote {
                    _ if branch.current => GREEN,
                    true => TEXT_DIM,
                    false => BLUE,
                };
                let icon = pos2(rect.left() + 16.0, y);
                draw_icon(ui.painter(), icon, icons::GIT_BRANCH, 13.0, color);
                let date = time::relative(branch.time, now);
                let date = line(ui, &date, theme::sans(11.0), TEXT_DIM, 90.0);
                let right = rect.right() - 9.0 - date.size().x;
                draw_line(ui.painter(), right, y, date);
                let font = if branch.current {
                    theme::bold(TEXT_SIZE)
                } else {
                    theme::sans(TEXT_SIZE)
                };
                let left = rect.left() + 30.0;
                let name = line(ui, &branch.name, font, TEXT_BRIGHT, right - left - 8.0);
                draw_line(ui.painter(), left, y, name);
                let hint = format!("Показать историю ветки {}", branch.name);
                if response.on_hover_text(hint).clicked() {
                    chosen = Some(branch.full.clone());
                }
            }
        }
    });
    chosen
}

impl HistoryView {
    pub fn show(&mut self, ui: &mut Ui, model: &mut Model) {
        let full = ui.max_rect();
        let bar = Rect::from_min_size(full.min, vec2(full.width(), BAR));
        ui.painter()
            .hline(bar.x_range(), bar.bottom() - 0.5, (1.0, BORDER));
        area(ui, "history-bar", bar.shrink2(vec2(10.0, 0.0)), |ui| {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                self::bar(ui, model)
            });
        });

        let rest = full.with_min_y(bar.bottom());
        let chosen = model.git.selected_commit().is_some();
        let max = (rest.width() - LIST_MIN).max(LIST_MIN);
        let width = (rest.width() * self.share).clamp(LIST_MIN, max);
        let list = match chosen {
            true => rest.with_max_x(rest.left() + width),
            false => rest,
        };
        let choice = area(ui, "history-list", list, |ui| commits(ui, model));
        match choice {
            Some(Choice::More) => model.load_more_history(),
            Some(Choice::Commit(hash)) => {
                let selected = model.git.history.selected.as_ref();
                let again = selected.is_some_and(|(selected, _)| *selected == hash);
                model.select_commit((!again).then_some(&hash));
            }
            None => {}
        }
        if !chosen {
            return;
        }
        let details = rest.with_min_x(list.right() + 1.0);
        area(ui, "history-details", details, |ui| self.details(ui, model));
        let line = Rect::from_x_y_ranges(list.right()..=details.left(), rest.y_range());
        if let (Some(x), _) = splitter(ui, "history-split", line, true) {
            self.share = (x - rest.left()) / rest.width();
        }
    }

    fn details(&mut self, ui: &mut Ui, model: &mut Model) {
        let git = &model.git;
        let (Some((commit, badges)), Some((_, changes))) =
            (git.selected_commit(), &git.history.selected)
        else {
            return;
        };
        if self.commit != commit.hash {
            self.commit.clone_from(&commit.hash);
            self.closed.clear();
        }
        let mut close = false;
        let mut open = None;
        // Another commit starts from the top.
        let scroll = ScrollArea::vertical().id_salt(&commit.hash);
        scroll.auto_shrink(false).show(ui, |ui| {
            let margin = eframe::egui::Margin::symmetric(14, 10);
            eframe::egui::Frame::new()
                .inner_margin(margin)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 6.0;
                    ui.horizontal_top(|ui| {
                        let width = ui.available_width() - 34.0;
                        ui.allocate_ui(vec2(width, 0.0), |ui| {
                            let subject = RichText::new(&commit.subject).font(theme::bold(14.5));
                            ui.set_width(width);
                            ui.add(Label::new(subject.color(TEXT_BRIGHT)).wrap());
                        });
                        let button = Button::icon(icons::X, "Закрыть коммит").small();
                        close = button.hint(ui, "Закрыть").clicked();
                    });
                    if !commit.body.is_empty() {
                        ui.add(Label::new(RichText::new(&commit.body).size(12.5)).wrap());
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(icons::USER)
                                .font(theme::icon_font(13.0))
                                .color(TEXT_DIM),
                        );
                        ui.label(RichText::new(&commit.author).font(theme::bold(12.5)));
                        let when = time::date_time(commit.timestamp);
                        let ago = time::relative(commit.timestamp, time::now_ms() / 1000);
                        let when = format!("{when} ({ago})");
                        ui.label(RichText::new(when).size(12.0).color(TEXT_DIM));
                    });
                    ui.horizontal(|ui| {
                        let short = commit.hash.get(..10).unwrap_or(&commit.hash);
                        ui.label(RichText::new(short).font(theme::mono(12.0)).color(TEXT_DIM));
                        let copy = Button::icon(icons::COPY, "Копировать номер коммита").small();
                        if copy.hint(ui, "Копировать номер коммита").clicked()
                        {
                            ui.ctx().copy_text(commit.hash.clone());
                        }
                        if commit.parents.len() > 1 {
                            let text = RichText::new("слияние").size(11.5).color(TEXT_DIM);
                            ui.label(text)
                                .on_hover_text("Показано, что изменилось в основной ветке");
                        }
                    });
                    if !badges.is_empty() {
                        let size = vec2(ui.available_width(), 18.0);
                        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                        let mut left = rect.left();
                        for badge in badges {
                            if rect.right() - left < 40.0 {
                                break;
                            }
                            let at = pos2(left, rect.center().y);
                            left = graph::draw_badge(ui, badge, at, rect.right() - left) + 5.0;
                        }
                    }
                });
            let y = ui.min_rect().bottom();
            ui.painter()
                .hline(ui.max_rect().x_range(), y, (1.0, BORDER));
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            match changes {
                Changes::Loading => menu_title(ui, "Загрузка…"),
                Changes::Failed(error) => {
                    ui.add(Label::new(RichText::new(error).color(RED)).wrap());
                }
                Changes::Ready(files, _) if files.is_empty() => {
                    menu_title(ui, "Файлы не менялись");
                }
                Changes::Ready(files, rows) => {
                    menu_title(ui, &totals(files));
                    ui.add_space(4.0);
                    open = self.tree(ui, files, rows);
                }
            }
            ui.add_space(10.0);
        });
        if close {
            model.select_commit(None);
        }
        if let Some(path) = open {
            model.open_changed_file(&path);
        }
    }

    /// Returns the path of a clicked file.
    fn tree(&mut self, ui: &mut Ui, files: &[ChangedFile], rows: &[Row]) -> Option<String> {
        let mut open = None;
        // Everything deeper than this is inside a closed folder.
        let mut hidden = usize::MAX;
        for row in rows {
            if row.depth() > hidden {
                continue;
            }
            hidden = usize::MAX;
            let size = vec2(ui.available_width(), ROW);
            let (_, rect) = ui.allocate_space(size);
            let is_closed = matches!(row, Row::Folder { path, .. } if self.closed.contains(path));
            if is_closed {
                hidden = row.depth();
            }
            if !ui.is_rect_visible(rect) {
                continue;
            }
            let left = rect.left() + 10.0 + row.depth() as f32 * INDENT;
            let right = rect.right() - 12.0;
            let y = rect.center().y;
            let key = match row {
                Row::Folder { path, .. } => path,
                Row::File { index, .. } => &files[*index].path,
            };
            let id = Id::unique(("changed", key));
            let response = ui.interact(rect, id, Sense::click());
            if response.hovered() {
                ui.painter().rect_filled(rect, 0.0, BG_HOVER);
            }
            match row {
                Row::Folder {
                    name, path, count, ..
                } => {
                    response.widget_info(|| {
                        WidgetInfo::selected(Role::TreeItem, true, !is_closed, name)
                    });
                    let arrow = match is_closed {
                        true => icons::CHEVRON_RIGHT,
                        false => icons::CHEVRON_DOWN,
                    };
                    draw_icon(ui.painter(), pos2(left + 6.0, y), arrow, 12.0, TEXT_DIM);
                    let icon = pos2(left + 21.0, y);
                    draw_icon(ui.painter(), icon, icons::FOLDER, 14.0, TEXT_DIM);
                    let count = line(ui, &count.to_string(), theme::sans(11.0), TEXT_DIM, 60.0);
                    let right = right - count.size().x;
                    draw_line(ui.painter(), right, y, count);
                    let left = left + 33.0;
                    let name = line(ui, name, theme::sans(12.5), TEXT, right - left - 8.0);
                    draw_line(ui.painter(), left, y, name);
                    if response.clicked() && !self.closed.remove(path) {
                        self.closed.insert(path.clone());
                    }
                }
                Row::File { index, .. } => {
                    let file = &files[*index];
                    let name = file.path.rsplit('/').next().unwrap_or(&file.path);
                    response.widget_info(|| WidgetInfo::labeled(Role::TreeItem, true, name));
                    let color = git_color(Some(file.kind)).unwrap_or(TEXT);
                    let icon = pos2(left + 21.0, y);
                    draw_icon(ui.painter(), icon, icons::FILE, 13.0, color);
                    let mut right = right;
                    if let Some((added, removed)) = file.lines {
                        for (sign, count, color) in [("−", removed, RED), ("+", added, GREEN)] {
                            if count > 0 {
                                let text = format!("{sign}{count}");
                                let text = line(ui, &text, theme::sans(11.0), color, 70.0);
                                right -= text.size().x;
                                draw_line(ui.painter(), right, y, text);
                                right -= 6.0;
                            }
                        }
                    }
                    let left = left + 33.0;
                    let galley = line(ui, name, theme::sans(12.5), color, right - left - 6.0);
                    draw_line(ui.painter(), left, y, galley);
                    if response.on_hover_text(about(file)).clicked() {
                        open = Some(file.path.clone());
                    }
                }
            }
        }
        open
    }
}

fn about(file: &ChangedFile) -> String {
    let kind = match (&file.renamed_from, file.kind) {
        (Some(from), _) => format!("Переименован из {from}"),
        (_, GitStatusKind::Added) => "Добавлен".into(),
        (_, GitStatusKind::Deleted) => "Удалён".into(),
        _ => "Изменён".into(),
    };
    format!("{}\n{kind}", file.path)
}

fn totals(files: &[ChangedFile]) -> String {
    let lines = files.iter().filter_map(|file| file.lines);
    let (added, removed) = lines.fold((0, 0), |sum, (added, removed)| {
        (sum.0 + added as usize, sum.1 + removed as usize)
    });
    format!(
        "Изменено файлов: {} · строк +{} −{}",
        with_spaces(files.len()),
        with_spaces(added),
        with_spaces(removed)
    )
}

fn bar(ui: &mut Ui, model: &mut Model) {
    let git = &model.git;
    let shown = git.history.branch.clone();
    let name = shown.as_ref().map_or("Все ветки", |full| {
        let branch = git.branches.iter().find(|branch| branch.full == *full);
        branch.map_or(full, |branch| &branch.name)
    });
    let button = Button::text(name)
        .with_icon(icons::GIT_BRANCH)
        .tail(icons::CHEVRON_DOWN)
        .max_text(260.0)
        .outlined();
    let response = button.hint(ui, "Какую ветку показывать");
    let mut chosen = None;
    Popup::menu(&response).show(|ui| {
        ui.set_width(300.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        let all = MenuRow {
            icon: Some(icons::GIT_BRANCH),
            checked: shown.is_none(),
            ..MenuRow::new("Все ветки")
        };
        if all.show(ui).clicked() {
            chosen = Some(None);
        }
        ui.separator();
        if let Some(branch) = branches(ui, git, shown.as_deref()) {
            chosen = Some(Some(branch));
        }
        if chosen.is_some() {
            ui.close();
        }
    });
    let log = git.history_log();
    let refresh = Button::icon(icons::REFRESH_CW, "Обновить граф").small();
    let refresh = refresh.busy(log.loading).hint(ui, "Обновить").clicked();
    let more = if log.has_more { "+" } else { "" };
    let count = format!("коммитов: {}{more}", with_spaces(log.commits.len()));
    ui.label(RichText::new(count).size(11.5).color(TEXT_DIM));
    if refresh {
        model.refresh_git_status();
        model.refresh_git_log();
    }
    if let Some(branch) = chosen {
        model.show_branch(branch);
    }
}

fn commits(ui: &mut Ui, model: &Model) -> Option<Choice> {
    let git = &model.git;
    let log = git.history_log();
    if log.commits.is_empty() {
        let text = match &log.error {
            Some(error) => error.as_str(),
            None if log.loading => "Загрузка…",
            None => "Коммитов пока нет",
        };
        empty_state(ui, text, |_| {});
        return None;
    }
    let selected = git.history.selected.as_ref();
    graph::list(ui, log, selected.map(|(hash, _)| hash.as_str()))
}
