//! The sidebar's sections (files, chats, git). Each one folds to its header, the ones below the
//! first open section can be resized, and they can be reordered by dragging a header.

use eframe::egui::{CursorIcon, Id, Rect, Role, Sense, Ui, WidgetInfo, pos2, vec2};

use super::theme::{self, *};
use super::widgets::*;
use super::{chat_list, graph, icons, tree};
use crate::model::Model;

pub const HEADER: f32 = 28.0;
const MIN_HEIGHT: f32 = 80.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
enum Section {
    Tree,
    Chats,
    Graph,
}

impl Section {
    const ALL: [Self; 3] = [Self::Tree, Self::Chats, Self::Graph];

    /// Names of the settings for the folded state and the height.
    fn settings(self) -> (&'static str, &'static str) {
        match self {
            Self::Tree => ("treeCollapsed", "treeHeight"),
            Self::Chats => ("chatsCollapsed", "chatsHeight"),
            Self::Graph => ("graphCollapsed", "graphHeight"),
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Tree => "Проект",
            Self::Chats => "Чаты",
            Self::Graph => "Git",
        }
    }
}

struct Pane {
    section: Section,
    collapsed: bool,
    height: f32,
}

pub struct Sidebar {
    /// From top to bottom.
    panes: Vec<Pane>,
    dragged: Option<Section>,
    chat_list: chat_list::ChatList,
}

impl Sidebar {
    pub fn new(model: &Model) -> Self {
        let mut order: Vec<Section> = model.setting("sidebarOrder").unwrap_or_default();
        if order.len() != 3 || !Section::ALL.iter().all(|section| order.contains(section)) {
            order = Section::ALL.into();
        }
        let panes = order.into_iter().map(|section| {
            let (collapsed, height) = section.settings();
            let default: f32 = match section {
                Section::Tree => 260.0,
                Section::Chats => 180.0,
                Section::Graph => 280.0,
            };
            Pane {
                section,
                collapsed: model.setting(collapsed).unwrap_or(false),
                height: model.setting(height).unwrap_or(default).max(MIN_HEIGHT),
            }
        });
        Self {
            panes: panes.collect(),
            dragged: None,
            chat_list: Default::default(),
        }
    }

    /// Heights of the sections. The topmost open one takes what the others leave.
    fn heights(&self, available: f32) -> Vec<f32> {
        let growing = self.panes.iter().position(|pane| !pane.collapsed);
        let mut heights: Vec<f32> = self
            .panes
            .iter()
            .map(|p| if p.collapsed { HEADER } else { p.height })
            .collect();
        if let Some(growing) = growing {
            heights[growing] = MIN_HEIGHT;
            // In a small window the open sections give way, the lowest ones first.
            let mut excess = heights.iter().sum::<f32>() - available;
            for (pane, height) in self.panes.iter().zip(&mut heights).rev() {
                if excess > 0.0 && !pane.collapsed {
                    let cut = excess.min(*height - MIN_HEIGHT).max(0.0);
                    *height -= cut;
                    excess -= cut;
                }
            }
            heights[growing] += (-excess).max(0.0);
        }
        heights
    }

    pub fn show(&mut self, ui: &mut Ui, model: &mut Model) {
        let full = ui.max_rect();
        ui.painter().rect_filled(full, 0.0, BG_PANEL);
        let heights = self.heights(full.height());
        let growing = self.panes.iter().position(|pane| !pane.collapsed);
        let mut top = full.top();
        let mut rects = Vec::new();
        for (index, height) in heights.into_iter().enumerate() {
            let rect = Rect::from_min_size(pos2(full.left(), top), vec2(full.width(), height));
            top += height;
            rects.push(rect);
            self.pane(ui, model, index, rect);
            let line = Rect::from_min_size(rect.min, vec2(rect.width(), 1.0));
            let pane = &mut self.panes[index];
            if !pane.collapsed && growing != Some(index) {
                let name = pane.section.settings().1;
                let (pointer, ended) = splitter(ui, name, line, false);
                if let Some(y) = pointer {
                    let max = (full.height() - 160.0).max(MIN_HEIGHT);
                    pane.height = (rect.bottom() - y).clamp(MIN_HEIGHT, max);
                }
                if ended {
                    model.save_setting(name, pane.height);
                }
            } else if index > 0 {
                ui.painter().rect_filled(line, 0.0, BORDER);
            }
        }
        self.reorder(ui, model, &rects);
    }

    fn pane(&mut self, ui: &mut Ui, model: &mut Model, index: usize, rect: Rect) {
        let Pane {
            section, collapsed, ..
        } = self.panes[index];
        let title = section.title();
        let header = Rect::from_min_size(rect.min, vec2(rect.width(), HEADER));
        let response = ui.interact(
            header,
            Id::unique(("header", title)),
            Sense::click_and_drag(),
        );
        response.widget_info(|| {
            WidgetInfo::selected(Role::DisclosureTriangle, true, !collapsed, title)
        });
        let color = if response.hovered() { TEXT } else { TEXT_DIM };
        let y = header.center().y;
        let arrow = if collapsed {
            icons::CHEVRON_RIGHT
        } else {
            icons::CHEVRON_DOWN
        };
        draw_icon(
            ui.painter(),
            pos2(header.left() + 13.0, y),
            arrow,
            14.0,
            color,
        );
        let galley = line(ui, &title.to_uppercase(), theme::bold(11.0), color, 200.0);
        let x = draw_line(ui.painter(), header.left() + 26.0, y, galley);
        let count = match section {
            Section::Tree => String::new(),
            Section::Chats => model.chats.list().len().to_string(),
            Section::Graph => {
                let more = if model.git.has_more { "+" } else { "" };
                format!("{}{more}", model.git.commits.len())
            }
        };
        if !count.is_empty() && count != "0" {
            let galley = line(ui, &count, theme::sans(11.0), TEXT_DIM, 60.0);
            draw_line(ui.painter(), x + 6.0, y, galley);
        }
        if response.drag_started() {
            self.dragged = Some(section);
        }
        if response.clicked() {
            self.panes[index].collapsed = !collapsed;
            model.save_setting(section.settings().0, !collapsed);
        }
        response.on_hover_text(if collapsed {
            "Развернуть раздел"
        } else {
            "Свернуть раздел"
        });
        if collapsed {
            return;
        }

        let buttons = header
            .with_min_x(header.right() - 64.0)
            .shrink2(vec2(6.0, 0.0));
        let body = rect.with_min_y(header.bottom());
        ui.painter()
            .hline(rect.x_range(), header.bottom() - 0.5, (1.0, BORDER));
        area(ui, &format!("buttons-{title}"), buttons, |ui| {
            let layout = eframe::egui::Layout::right_to_left(eframe::egui::Align::Center);
            ui.with_layout(layout, |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                match section {
                    Section::Tree => tree::buttons(ui, model),
                    Section::Chats => self.chat_list.buttons(ui, model),
                    Section::Graph => graph::buttons(ui, model),
                }
            });
        });
        area(ui, &format!("body-{title}"), body, |ui| match section {
            Section::Tree => tree::show(ui, model),
            Section::Chats => self.chat_list.show(ui, model),
            Section::Graph => graph::show(ui, model),
        });
    }

    fn reorder(&mut self, ui: &Ui, model: &Model, rects: &[Rect]) {
        let Some(dragged) = self.dragged else {
            return;
        };
        let (pointer, released) =
            ui.input(|i| (i.pointer.interact_pos(), !i.pointer.primary_down()));
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        // The place between sections nearest to the pointer.
        let pointer = pointer.unwrap_or(rects[0].min);
        let slot = rects
            .iter()
            .filter(|rect| pointer.y > rect.center().y)
            .count();
        let from = self
            .panes
            .iter()
            .position(|p| p.section == dragged)
            .unwrap_or(0);
        let moves = slot != from && slot != from + 1;
        if moves {
            let y = rects
                .get(slot)
                .map_or(rects[rects.len() - 1].bottom() - 1.0, |r| r.top());
            ui.painter().hline(rects[0].x_range(), y, (2.0, ACCENT));
        }
        if released {
            self.dragged = None;
            if moves {
                let pane = self.panes.remove(from);
                self.panes
                    .insert(if slot > from { slot - 1 } else { slot }, pane);
                let order: Vec<Section> = self.panes.iter().map(|pane| pane.section).collect();
                model.save_setting("sidebarOrder", order);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heights(collapsed: [bool; 3], available: f32) -> Vec<f32> {
        let pane = |(section, collapsed)| Pane {
            section,
            collapsed,
            height: 200.0,
        };
        let panes = Section::ALL.into_iter().zip(collapsed).map(pane).collect();
        Sidebar {
            panes,
            dragged: None,
            chat_list: Default::default(),
        }
        .heights(available)
    }

    #[test]
    fn the_first_open_section_takes_the_free_space() {
        assert_eq!(heights([false; 3], 700.0), [300.0, 200.0, 200.0]);
        assert_eq!(heights([true, false, false], 700.0), [HEADER, 472.0, 200.0]);
        assert_eq!(heights([true; 3], 700.0), [HEADER; 3]);
        // Too little space: the lower ones shrink first.
        assert_eq!(heights([false; 3], 400.0), [80.0, 200.0, 120.0]);
        assert_eq!(heights([false; 3], 100.0), [80.0; 3]);
    }
}
