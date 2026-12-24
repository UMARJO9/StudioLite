//! The commit graph: a section of the sidebar and the list in the tab.

use eframe::egui::{
    Color32, Pos2, Rect, Role, ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui, WidgetInfo,
    epaint::CubicBezierShape, pos2, vec2,
};

use super::icons;
use super::theme::{self, *};
use super::widgets::*;
use crate::model::Model;
use crate::model::git::Log;
use crate::text::git_graph::Edge;
use crate::text::git_refs::{RefBadge, RefKind};
use crate::text::time;

const ROW: f32 = 24.0;
const LANE: f32 = 12.0;
const PADDING: f32 = 8.0;
/// Lanes beyond this are cut off so a wide history can't push the text out of view.
const MAX_LANES: usize = 12;
const LINE_WIDTH: f32 = 1.6;

pub fn buttons(ui: &mut Ui, model: &mut Model) {
    let refresh = Button::icon(icons::REFRESH_CW, "Обновить git").small();
    if refresh
        .busy(model.git.log.loading)
        .hint(ui, "Обновить")
        .clicked()
    {
        model.refresh_git_status();
        model.refresh_git_log();
    }
}

fn empty_text(model: &Model) -> &'static str {
    match &model.project.info {
        None => "",
        Some(info) if !info.git_available => "git не найден",
        Some(info) if !info.is_git_repo => "Папка не является git-репозиторием",
        Some(_) if model.git.log.loading => "Загрузка…",
        Some(_) => "В репозитории пока нет коммитов",
    }
}

pub fn show(ui: &mut Ui, model: &mut Model) {
    let log = &model.git.log;
    if log.commits.is_empty() {
        return empty_state(ui, empty_text(model), |_| {});
    }
    match list(ui, log, None) {
        Some(Choice::More) => model.load_more_commits(),
        Some(Choice::Commit(hash)) => {
            model.open_history();
            model.show_branch(None);
            model.select_commit(Some(&hash));
        }
        None => {}
    }
}

/// What was clicked in the list.
pub enum Choice {
    Commit(String),
    /// The next page.
    More,
}

/// The graph with a row for every commit.
pub fn list(ui: &mut Ui, log: &Log, selected: Option<&str>) -> Option<Choice> {
    let count = log.commits.len();
    ui.spacing_mut().item_spacing.y = 0.0;
    let lanes = log.graph.lane_count.clamp(1, MAX_LANES);
    let graph_width = PADDING * 2.0 + (lanes - 1) as f32 * LANE;
    let now = time::now_ms() / 1000;
    let mut choice = None;
    ScrollArea::vertical()
        .auto_shrink(false)
        .show_viewport(ui, |ui, viewport| {
            let footer = if log.has_more { 38.0 } else { 0.0 };
            let width = ui.available_width();
            let (_, full) = ui.allocate_space(vec2(width, count as f32 * ROW + footer));
            let first = (viewport.top() / ROW).floor().max(0.0) as usize;
            let end = ((viewport.bottom() / ROW).ceil().max(0.0) as usize).min(count);
            for index in first..end {
                let top = full.top() + index as f32 * ROW;
                let rect = Rect::from_min_size(pos2(full.left(), top), vec2(width, ROW));
                let commit = &log.commits[index].hash;
                let chosen = selected == Some(commit);
                if row(ui, log, index, rect, graph_width, now, chosen) {
                    choice = Some(Choice::Commit(commit.clone()));
                }
            }
            if log.has_more {
                let slot = full.with_min_y(full.bottom() - footer + 8.0);
                area(ui, "load-more", slot, |ui| {
                    ui.vertical_centered(|ui| {
                        let loading = log.loading;
                        let text = if loading {
                            "Загрузка…"
                        } else {
                            "Загрузить ещё"
                        };
                        let button = Button::text(text).small().outlined().enabled(!loading);
                        if button.show(ui).clicked() {
                            choice = Some(Choice::More);
                        }
                    });
                });
            }
        });
    choice
}

fn lane_x(rect: Rect, lane: usize) -> f32 {
    rect.left() + PADDING + lane as f32 * LANE
}

fn edge_shape(rect: Rect, edge: &Edge, y1: f32, y2: f32) -> Shape {
    let from = pos2(lane_x(rect, edge.from), y1);
    let to = pos2(lane_x(rect, edge.to), y2);
    let stroke = Stroke::new(LINE_WIDTH, LANES[edge.color % LANES.len()]);
    if edge.from == edge.to {
        return Shape::line_segment([from, to], stroke);
    }
    let middle = (y1 + y2) / 2.0;
    let points = [from, pos2(from.x, middle), pos2(to.x, middle), to];
    CubicBezierShape::from_points_stroke(points, false, Color32::TRANSPARENT, stroke).into()
}

/// Returns whether it was clicked.
fn row(
    ui: &mut Ui,
    log: &Log,
    index: usize,
    rect: Rect,
    graph_width: f32,
    now: i64,
    selected: bool,
) -> bool {
    let commit = &log.commits[index];
    let graph = &log.graph.rows[index];
    let response = ui.interact(rect, ui.scope_id().with(&commit.hash), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::ListItem, true, selected, &commit.subject));
    if selected || response.hovered() {
        let fill = if selected { BG_ACTIVE } else { BG_HOVER };
        ui.painter().rect_filled(rect, 0.0, fill);
    }

    let center = Pos2::new(lane_x(rect, graph.lane), rect.center().y);
    let lanes = ui.painter_at(Rect::from_min_size(rect.min, vec2(graph_width, ROW)));
    // Halves overlap a little so that no gap shows between them.
    let top = graph
        .top
        .iter()
        .map(|e| edge_shape(rect, e, rect.top() - 0.5, center.y));
    let bottom = graph
        .bottom
        .iter()
        .map(|e| edge_shape(rect, e, center.y, rect.bottom() + 0.5));
    lanes.extend(top.chain(bottom).collect::<Vec<_>>());
    let color = LANES[graph.color % LANES.len()];
    // A merge is a hollow circle.
    let fill = if commit.parents.len() > 1 {
        BG_PANEL
    } else {
        color
    };
    lanes.circle(center, 3.6, fill, Stroke::new(LINE_WIDTH, color));

    let mut right = rect.right() - 10.0;
    let date = time::relative(commit.timestamp, now);
    let date = line(ui, &date, theme::sans(11.0), TEXT_DIM, 100.0);
    right -= date.size().x;
    draw_line(ui.painter(), right, center.y, date);
    if rect.width() > 420.0 {
        let author = line(ui, &commit.author, theme::sans(11.0), TEXT_DIM, 110.0);
        right -= author.size().x + 8.0;
        draw_line(ui.painter(), right, center.y, author);
    }
    let mut left = rect.left() + graph_width + 6.0;
    for badge in &log.refs[index] {
        // Always leave some room for the message.
        if right - left < 90.0 {
            break;
        }
        left = draw_badge(
            ui,
            badge,
            pos2(left, center.y),
            (right - left - 50.0).min(130.0),
        ) + 5.0;
    }
    let subject = line(
        ui,
        &commit.subject,
        theme::sans(12.0),
        TEXT_BRIGHT,
        right - left - 8.0,
    );
    draw_line(ui.painter(), left, center.y, subject);

    if response.hovered() {
        let mut text = format!(
            "{}\n{}, {}\n\n{}",
            commit.hash,
            commit.author,
            time::date_time(commit.timestamp),
            commit.subject
        );
        if !commit.body.is_empty() {
            text.push_str(&format!("\n\n{}", commit.body));
        }
        response.on_hover_text(text).clicked()
    } else {
        response.clicked()
    }
}

/// Returns where the badge ends.
pub fn draw_badge(ui: &Ui, badge: &RefBadge, at: Pos2, max_width: f32) -> f32 {
    let (icon, [fill, border, text]) = match badge.kind {
        RefKind::Head => (None, BADGE_HEAD),
        RefKind::Branch => (Some(icons::GIT_BRANCH), BADGE_BRANCH),
        RefKind::Remote => (Some(icons::GIT_BRANCH), BADGE_REMOTE),
        RefKind::Tag => (Some(icons::TAG), BADGE_TAG),
        RefKind::Other => (None, BADGE_OTHER),
    };
    let font = if badge.current {
        theme::bold(10.5)
    } else {
        theme::sans(10.5)
    };
    let icon_width = if icon.is_some() { 13.0 } else { 0.0 };
    let galley = line(ui, &badge.name, font, text, max_width - icon_width - 10.0);
    let size = vec2(galley.size().x + icon_width + 10.0, 16.0);
    let rect = Rect::from_min_size(pos2(at.x, at.y - 8.0), size);
    let border = if badge.current && badge.kind == RefKind::Branch {
        GREEN
    } else {
        border
    };
    ui.painter().rect(
        rect,
        3.0,
        fill,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    if let Some(icon) = icon {
        draw_icon(
            ui.painter(),
            pos2(rect.left() + 10.0, at.y),
            icon,
            10.0,
            text,
        );
    }
    draw_line(ui.painter(), rect.left() + 5.0 + icon_width, at.y, galley);
    rect.right()
}
