//! The tab with the graph: commits of all branches or of one, and what a commit has changed.

use std::collections::HashSet;

use eframe::egui::{
    Align, Color32, Id, Label, Layout, Popup, Rect, RichText, Role, ScrollArea, Sense, Ui,
    WidgetInfo, pos2, text::LayoutJob, vec2,
};

use super::graph::{self, Choice};
use super::icons;
use super::lines::{LineView, Lines, Selection, Side};
use super::theme::{self, *};
use super::viewer::{layout_line, with_spaces};
use super::widgets::*;
use crate::backend::git::GitStatusKind;
use crate::model::Model;
use crate::model::git::{Changes, Git, STASHES};
use crate::text::git_changes::{ChangedFile, Row};
use crate::text::git_patch::{Kind, Patch, PatchRow};
use crate::text::time;

const FONT: f32 = 12.0;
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
    /// Selected text of the shown changes.
    selection: Selection,
    /// A stash the user is asked about: its commit, its title and whether to remove it.
    asking: Option<(String, String, bool)>,
}

impl Default for HistoryView {
    fn default() -> Self {
        Self {
            share: 0.55,
            closed: HashSet::new(),
            commit: String::new(),
            selection: Selection::default(),
            asking: None,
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
        for (title, remote) in [
            (tr!("Локальные", "Local"), false),
            (tr!("Удалённые", "Remote"), true),
        ] {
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
                let hint = trf!(
                    "Показать историю ветки {}",
                    "Show the history of branch {}",
                    branch.name
                );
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

        self.ask(ui, model);
        let rest = full.with_min_y(bar.bottom());
        let chosen = model.git.selected_commit().is_some();
        let max = (rest.width() - LIST_MIN).max(LIST_MIN);
        let width = (rest.width() * self.share).clamp(LIST_MIN, max);
        let list = match chosen {
            true => rest.with_max_x(rest.left() + width),
            false => rest,
        };
        let choice = if chosen && model.git.history.change.is_some() {
            area(ui, "history-change", list, |ui| self.change(ui, model));
            None
        } else {
            area(ui, "history-list", list, |ui| commits(ui, model))
        };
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

    /// What has changed in a file, in place of the commits.
    fn change(&mut self, ui: &mut Ui, model: &mut Model) {
        let git = &model.git;
        let (Some(change), Some((hash, _))) = (&git.history.change, &git.history.selected) else {
            return;
        };
        let file = &change.file;
        let full = ui.max_rect();
        let bar = Rect::from_min_size(full.min, vec2(full.width(), 32.0));
        ui.painter()
            .hline(bar.x_range(), bar.bottom() - 0.5, (1.0, BORDER));
        let (mut back, mut open) = (false, false);
        area(ui, "change-bar", bar.shrink2(vec2(8.0, 0.0)), |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if file.kind != GitStatusKind::Deleted {
                    let button = Button::icon(
                        icons::FILE,
                        tr!("Открыть файл целиком", "Open the whole file"),
                    )
                    .small();
                    let hint = tr!(
                        "Открыть файл целиком, каким он стал сейчас",
                        "Open the whole file as it is now"
                    );
                    open = button.hint(ui, hint).clicked();
                }
                if let Some((added, removed)) = file.lines {
                    for (sign, count, color) in [("−", removed, RED), ("+", added, GREEN)] {
                        if count > 0 {
                            let text = format!("{sign}{count}");
                            ui.label(RichText::new(text).size(11.5).color(color));
                        }
                    }
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let button =
                        Button::text(tr!("Коммиты", "Commits")).with_icon(icons::CHEVRON_LEFT);
                    back = button
                        .small()
                        .hint(ui, tr!("Вернуться к коммитам", "Back to the commits"))
                        .clicked();
                    let color = git_color(Some(file.kind)).unwrap_or(TEXT);
                    let path = RichText::new(&file.path).size(12.0).color(color);
                    ui.add(Label::new(path).truncate())
                        .on_hover_text(about(file));
                });
            });
        });
        let mut body = full.with_min_y(bar.bottom());
        let remark = match &change.patch {
            Some(Ok(patch)) if patch.only_line_ends => Some(tr!(
                "Текст тот же: изменились только концы строк (Windows или Unix).",
                "The text is the same: only the line endings have changed (Windows or \
                     Unix)."
            )),
            Some(Ok(patch)) if patch.cut => Some(tr!(
                "Изменений очень много: показаны не полностью.",
                "There are too many changes: not all of them are shown."
            )),
            _ => None,
        };
        if let Some(remark) = remark {
            let notice = Rect::from_min_size(body.min, vec2(body.width(), 26.0));
            body.min.y = notice.bottom();
            ui.painter().rect_filled(notice, 0.0, BG_BANNER);
            let width = notice.width() - 20.0;
            let text = line(ui, remark, theme::sans(12.0), YELLOW, width);
            draw_line(ui.painter(), notice.left() + 10.0, notice.center().y, text);
        }
        area(ui, "change-body", body, |ui| match &change.patch {
            None => empty_state(ui, tr!("Загрузка…", "Loading…"), |_| {}),
            Some(Err(error)) => empty_state(ui, "", |ui| {
                ui.colored_label(RED, error);
            }),
            Some(Ok(patch)) if patch.binary => {
                empty_state(
                    ui,
                    tr!(
                        "Это не текстовый файл — показать изменения нельзя.",
                        "This is not a text file, so its changes cannot be shown."
                    ),
                    |_| {},
                );
            }
            Some(Ok(patch)) if patch.rows.is_empty() => {
                let text = match &file.renamed_from {
                    Some(from) => trf!(
                        "Файл переименован, содержимое то же.\nРаньше: {from}",
                        "The file was renamed, its content is the same.\nBefore: {from}"
                    ),
                    None if file.kind == GitStatusKind::Modified => tr!(
                        "Содержимое то же: изменились только права файла.",
                        "The content is the same: only the file permissions have changed."
                    )
                    .into(),
                    None => tr!("Файл пустой.", "The file is empty.").into(),
                };
                empty_state(ui, &text, |_| {});
            }
            Some(Ok(patch)) => {
                let last = |side: fn(&PatchRow) -> Option<usize>| {
                    let last = patch.rows.iter().rev().find_map(side);
                    last.map_or(0.0, |last| {
                        last.to_string().len().max(2) as f32 * 7.0 + 10.0
                    })
                };
                let columns = [last(|row| row.old), last(|row| row.new)];
                let draw = |ui: &mut Ui, index: usize, rect: Rect, _: bool| {
                    numbers(ui, &patch.rows[index], columns, rect);
                };
                let view = LineView {
                    id: Id::unique(("change", hash, &file.path)),
                    name: tr!("Изменения файла", "File changes"),
                    row_height: 19.0,
                    font_size: FONT,
                    numbers: false,
                    follow: false,
                    scroll_to_end: false,
                    scroll_to: None,
                    side: Some(Side {
                        width: columns[0] + columns[1] + 18.0,
                        draw: &draw,
                    }),
                    actions: None,
                };
                view.show(ui, patch, &mut self.selection);
            }
        });
        let path = file.path.clone();
        if back {
            model.show_change(None);
        }
        if open {
            model.open_changed_file(&path);
        }
    }

    /// Asks before the working files are changed or a stash is lost.
    fn ask(&mut self, ui: &mut Ui, model: &mut Model) {
        let Some((hash, title, remove)) = self.asking.clone() else {
            return;
        };
        let frame = eframe::egui::Frame::popup(ui.style()).inner_margin(16);
        let modal = eframe::egui::Modal::new(Id::unique("stash-ask")).frame(frame);
        let answer = modal.show(ui.ctx(), |ui| {
            ui.set_width(420.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            let question = match remove {
                true => tr!("Удалить набор?", "Delete the stash?"),
                false => tr!("Применить набор?", "Apply the stash?"),
            };
            ui.label(
                RichText::new(question)
                    .font(theme::bold(15.0))
                    .color(TEXT_BRIGHT),
            );
            ui.add(Label::new(RichText::new(&title).size(12.5)).wrap());
            let text = match remove {
                true => tr!(
                    "Отложенные изменения будут удалены навсегда. Вернуть их не получится.",
                    "The stashed changes will be deleted forever. They cannot be brought \
                     back."
                ),
                false => {
                    tr!(
                        "Изменения набора попадут в рабочие файлы проекта. Сам набор останется в \
                     списке. Если файлы с тех пор менялись, git может отказаться или оставить \
                     конфликты.",
                        "The changes of the stash will go into the working files of the \
                         project. The stash itself will stay in the list. If the files have \
                         changed since then, git may refuse or leave conflicts."
                    )
                }
            };
            ui.add(Label::new(RichText::new(text).size(12.0).color(TEXT_DIM)).wrap());
            let mut answer = None;
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let yes = match remove {
                    true => Button::text(tr!("Удалить набор", "Delete stash"))
                        .color(RED)
                        .outlined(),
                    false => Button::text(tr!("Применить набор", "Apply stash")).primary(),
                };
                if yes.show(ui).clicked() {
                    answer = Some(true);
                }
                if Button::text(tr!("Отмена", "Cancel"))
                    .outlined()
                    .show(ui)
                    .clicked()
                {
                    answer = Some(false);
                }
            });
            answer
        });
        let escape = eframe::egui::Key::Escape;
        let escape = ui.input_mut(|i| i.consume_key(eframe::egui::Modifiers::NONE, escape));
        match answer.inner {
            Some(true) => {
                self.asking = None;
                model.act_on_stash(&hash, remove);
            }
            Some(false) => self.asking = None,
            None if escape => self.asking = None,
            None => {}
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
        let mut ask = None;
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
                        let button =
                            Button::icon(icons::X, tr!("Закрыть коммит", "Close the commit"))
                                .small();
                        close = button.hint(ui, tr!("Закрыть", "Close")).clicked();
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
                        let copy = Button::icon(
                            icons::COPY,
                            tr!("Копировать номер коммита", "Copy the commit hash"),
                        )
                        .small();
                        if copy
                            .hint(ui, tr!("Копировать номер коммита", "Copy the commit hash"))
                            .clicked()
                        {
                            ui.ctx().copy_text(commit.hash.clone());
                        }
                        if commit.parents.len() > 1 && !git.shows_stashes() {
                            let text = RichText::new(tr!("слияние", "merge"))
                                .size(11.5)
                                .color(TEXT_DIM);
                            ui.label(text).on_hover_text(tr!(
                                "Показано, что изменилось в основной ветке",
                                "Shows what has changed in the main branch"
                            ));
                        }
                    });
                    if git.shows_stashes() {
                        ui.horizontal(|ui| {
                            let busy = git.history.acting;
                            let apply = Button::text(tr!("Применить", "Apply")).small().primary();
                            let hint = tr!(
                                "Вернуть эти изменения в рабочие файлы. Набор останется",
                                "Bring these changes back to the working files. The stash \
                                 will stay"
                            );
                            if apply.busy(busy).enabled(!busy).hint(ui, hint).clicked() {
                                ask = Some(false);
                            }
                            let remove = Button::text(tr!("Удалить", "Delete"))
                                .small()
                                .outlined()
                                .color(RED);
                            if remove
                                .enabled(!busy)
                                .hint(
                                    ui,
                                    tr!("Удалить набор навсегда", "Delete the stash forever"),
                                )
                                .clicked()
                            {
                                ask = Some(true);
                            }
                        });
                    }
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
                Changes::Loading => menu_title(ui, tr!("Загрузка…", "Loading…")),
                Changes::Failed(error) => {
                    ui.add(Label::new(RichText::new(error).color(RED)).wrap());
                }
                Changes::Ready(files, _) if files.is_empty() => {
                    menu_title(ui, tr!("Файлы не менялись", "No files were changed"));
                }
                Changes::Ready(files, rows) => {
                    menu_title(ui, &totals(files));
                    ui.add_space(4.0);
                    let shown = git.history.change.as_ref();
                    let shown = shown.map(|change| change.file.path.as_str());
                    open = self.tree(ui, files, rows, shown);
                }
            }
            ui.add_space(10.0);
        });
        if let Some(remove) = ask {
            self.asking = Some((commit.hash.clone(), commit.subject.clone(), remove));
        }
        if close {
            model.select_commit(None);
        }
        if let Some(path) = open {
            let shown = model.git.history.change.as_ref();
            let again = shown.is_some_and(|change| change.file.path == path);
            self.selection = Selection::default();
            model.show_change((!again).then_some(&path));
        }
    }

    /// Returns the path of a clicked file.
    fn tree(
        &mut self,
        ui: &mut Ui,
        files: &[ChangedFile],
        rows: &[Row],
        shown: Option<&str>,
    ) -> Option<String> {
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
            let selected = matches!(row, Row::File { .. }) && shown == Some(key);
            if selected || response.hovered() {
                let fill = if selected { BG_ACTIVE } else { BG_HOVER };
                ui.painter().rect_filled(rect, 0.0, fill);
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
                    response
                        .widget_info(|| WidgetInfo::selected(Role::TreeItem, true, selected, name));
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

impl Lines for Patch {
    fn count(&self) -> usize {
        self.rows.len()
    }

    fn text(&self, line: usize) -> &str {
        &self.rows[line].text
    }

    fn layout(&self, line: usize) -> LayoutJob {
        let Some((document, line)) = self.document(line) else {
            let text = self.rows[line].text.clone();
            return LayoutJob::simple_singleline(text, theme::sans(11.5), TEXT_DIM);
        };
        let mut job = LayoutJob {
            break_on_newline: false,
            ..Default::default()
        };
        job.wrap.max_width = f32::INFINITY;
        layout_line(document, line, FONT, &mut job);
        job
    }

    fn longest(&self) -> usize {
        self.longest
    }

    fn background(&self, line: usize) -> Option<Color32> {
        fill(self.rows[line].kind)
    }
}

fn fill(kind: Kind) -> Option<Color32> {
    match kind {
        Kind::Same => None,
        Kind::Added => Some(BG_ADDED),
        Kind::Removed => Some(BG_REMOVED),
        Kind::Note => Some(BG_PANEL),
    }
}

/// Line numbers before and after the commit and the sign of a change.
fn numbers(ui: &Ui, row: &PatchRow, columns: [f32; 2], rect: Rect) {
    if let Some(color) = fill(row.kind) {
        // The text is drawn a little further to the right.
        let rect = rect.with_max_x(rect.right() + 4.0);
        ui.painter().rect_filled(rect, 0.0, color);
    }
    let y = rect.center().y;
    let mut right = rect.left();
    for (number, width) in [row.old, row.new].into_iter().zip(columns) {
        right += width;
        if let Some(number) = number {
            let text = number.to_string();
            let text = line(ui, &text, theme::mono(11.0), TEXT_DIM, width);
            draw_line(ui.painter(), right - text.size().x, y, text);
        }
    }
    let (sign, color) = match row.kind {
        Kind::Added => ("+", GREEN),
        Kind::Removed => ("−", RED),
        _ => return,
    };
    let sign = line(ui, sign, theme::mono(FONT), color, 12.0);
    draw_line(ui.painter(), right + 8.0, y, sign);
}

fn about(file: &ChangedFile) -> String {
    let kind = match (&file.renamed_from, file.kind) {
        (Some(from), _) => trf!("Переименован из {from}", "Renamed from {from}"),
        (_, GitStatusKind::Added) => tr!("Добавлен", "Added").into(),
        (_, GitStatusKind::Untracked) => tr!(
            "Новый файл, которого не было в git",
            "A new file that was not in git"
        )
        .into(),
        (_, GitStatusKind::Deleted) => tr!("Удалён", "Deleted").into(),
        _ => tr!("Изменён", "Modified").into(),
    };
    format!("{}\n{kind}", file.path)
}

fn totals(files: &[ChangedFile]) -> String {
    let lines = files.iter().filter_map(|file| file.lines);
    let (added, removed) = lines.fold((0, 0), |sum, (added, removed)| {
        (sum.0 + added as usize, sum.1 + removed as usize)
    });
    trf!(
        "Изменено файлов: {} · строк +{} −{}",
        "Files changed: {} · lines +{} −{}",
        with_spaces(files.len()),
        with_spaces(added),
        with_spaces(removed)
    )
}

/// How what `git stash` has put aside is called.
pub fn stashes_title() -> &'static str {
    tr!("Отложенное (stash)", "Stashes")
}

fn bar(ui: &mut Ui, model: &mut Model) {
    let git = &model.git;
    let shown = git.history.branch.clone();
    let stashes = git.shows_stashes();
    let name = shown
        .as_ref()
        .map_or(tr!("Все ветки", "All branches"), |full| {
            let branch = git.branches.iter().find(|branch| branch.full == *full);
            branch.map_or(full, |branch| &branch.name)
        });
    let name = if stashes { stashes_title() } else { name };
    let button = Button::text(name)
        .with_icon(icons::GIT_BRANCH)
        .tail(icons::CHEVRON_DOWN)
        .max_text(260.0)
        .outlined();
    let response = button.hint(ui, tr!("Какую ветку показывать", "Which branch to show"));
    let mut chosen = None;
    Popup::menu(&response).show(|ui| {
        ui.set_width(300.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        let all = MenuRow {
            icon: Some(icons::GIT_BRANCH),
            checked: shown.is_none(),
            ..MenuRow::new(tr!("Все ветки", "All branches"))
        };
        if all.show(ui).clicked() {
            chosen = Some(None);
        }
        let aside = MenuRow {
            icon: Some(icons::PACKAGE),
            checked: stashes,
            hint: tr!(
                "то, что убрано командой git stash",
                "what git stash has put aside"
            ),
            ..MenuRow::new(stashes_title())
        };
        if aside.show(ui).clicked() {
            chosen = Some(Some(STASHES.to_string()));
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
    let refresh =
        Button::icon(icons::REFRESH_CW, tr!("Обновить граф", "Refresh the graph")).small();
    let refresh = refresh
        .busy(log.loading)
        .hint(ui, tr!("Обновить", "Refresh"))
        .clicked();
    let more = if log.has_more { "+" } else { "" };
    let what = if stashes {
        tr!("наборов", "stashes")
    } else {
        tr!("коммитов", "commits")
    };
    let count = format!("{what}: {}{more}", with_spaces(log.commits.len()));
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
            None if log.loading => tr!("Загрузка…", "Loading…"),
            None if git.shows_stashes() => {
                tr!(
                    "Отложенных изменений нет. Они появляются после команды git stash.",
                    "There are no stashed changes. They appear after the git stash command."
                )
            }
            None => tr!("Коммитов пока нет", "No commits yet"),
        };
        empty_state(ui, text, |_| {});
        return None;
    }
    let selected = git.history.selected.as_ref();
    graph::list(ui, log, selected.map(|(hash, _)| hash.as_str()))
}
