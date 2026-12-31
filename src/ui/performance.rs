//! The "Performance" tab: the processor, memory and frames over the last minutes.

use eframe::egui::{
    Align, Color32, Id, Layout, Mesh, Pos2, Rect, Role, ScrollArea, Sense, Shape, Stroke, Ui,
    WidgetInfo, pos2, vec2,
};

use super::icons;
use super::theme::{self, *};
use super::viewer::size_text;
use super::widgets::*;
use crate::model::Model;
use crate::model::performance::{HISTORY, Performance, State};
use crate::text::performance::{Memory, Sample};

const BAR: f32 = 42.0;
const FOOT: f32 = 24.0;
const MIN_PANEL: f32 = 118.0;
/// The column with numbers, left of a graph.
const NUMBERS: f32 = 190.0;
const NARROW_NUMBERS: f32 = 128.0;
/// A narrower tab leaves more of its width to the graphs.
const NARROW: f32 = 460.0;
/// The shortest time a graph shows, in seconds.
const MIN_SPAN: f64 = 60.0;
const MB: f32 = 1_048_576.0;
/// Neighbours in the graph of memory; told apart by those who do not see all colours too.
const MEMORY: [Color32; 4] = [BLUE, YELLOW, LANES[3], GREEN];

type Kind = fn(&Memory) -> u64;

fn kinds() -> [(&'static str, Kind); 4] {
    [
        ("Java", |m| m.java),
        ("Native", |m| m.native),
        (tr!("Графика", "Graphics"), |m| m.graphics),
        (tr!("Остальное", "Other"), |m| m.other),
    ]
}

/// The end of the scale: the first round number that is not less.
fn scale(peak: f32, steps: &[f32]) -> f32 {
    let last = steps.last().copied().unwrap_or(1.0);
    let step = steps.iter().copied().find(|step| *step >= peak);
    step.unwrap_or_else(|| (peak / last).ceil() * last)
}

fn percent(value: f32) -> String {
    match value {
        ..10.0 => format!("{value:.1} %"),
        _ => format!("{value:.0} %"),
    }
}

/// `40 с назад`, `2 мин назад`
fn ago(seconds: f64) -> String {
    let seconds = seconds.round() as u64;
    match (seconds / 60, seconds % 60) {
        (0, 0) => tr!("сейчас", "now").into(),
        (0, s) => trf!("{s} с назад", "{s} s ago"),
        (m, 0) => trf!("{m} мин назад", "{m} min ago"),
        (m, s) => trf!("{m} мин {s} с назад", "{m} min {s} s ago"),
    }
}

/// One of the values stacked in a graph.
struct Layer<'a> {
    color: Color32,
    value: &'a dyn Fn(&Sample) -> Option<f32>,
}

/// What a panel shows.
struct Panel<'a> {
    name: &'static str,
    title: &'static str,
    hint: &'static str,
    value: String,
    /// Below the value, with the colour in the graph if it is there.
    notes: Vec<(Option<Color32>, String)>,
    /// From the bottom to the top.
    layers: Vec<Layer<'a>>,
    top: f32,
    mark: &'a dyn Fn(f32) -> String,
    /// Seconds between two points that still belong together.
    gap: f64,
}

/// The part of time that is shown.
#[derive(Clone, Copy)]
struct Span {
    end: f64,
    length: f64,
}

#[derive(Default)]
pub struct PerformanceView {
    /// The moment under the pointer, the same in all graphs.
    pointed: Option<f64>,
}

impl PerformanceView {
    pub fn show(&mut self, ui: &mut Ui, model: &mut Model) {
        let rect = ui.max_rect();
        let bar = rect.with_max_y(rect.top() + BAR);
        let foot = rect.with_min_y(rect.bottom() - FOOT);
        let body = Rect::from_min_max(bar.left_bottom(), foot.right_top());
        area(ui, "performance-bar", bar.shrink2(vec2(10.0, 0.0)), |ui| {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                self.bar(ui, model);
            });
        });
        ui.painter()
            .hline(bar.x_range(), bar.bottom() - 0.5, (1.0, BORDER));
        area(ui, "performance-body", body, |ui| {
            if model.performance.samples.is_empty() {
                nothing(ui, model);
            } else {
                self.panels(ui, &model.performance);
            }
        });
        area(ui, "performance-foot", foot, |ui| {
            self.foot(ui, &model.performance)
        });
    }

    fn bar(&self, ui: &mut Ui, model: &mut Model) {
        if model.performance.state == State::Off {
            let blocked = model.performance_blocked();
            let start = Button::text(tr!("Начать", "Start")).with_icon(icons::PLAY);
            let hint = blocked.unwrap_or(tr!(
                "Замерить приложение на выбранном устройстве",
                "Measure the app on the chosen device"
            ));
            let start = start.primary().enabled(blocked.is_none());
            if start.hint(ui, hint).clicked() {
                model.start_performance();
            }
        } else {
            let stop = Button::text(tr!("Остановить", "Stop")).with_icon(icons::SQUARE);
            let hint = tr!(
                "Остановить замер. Графики останутся",
                "Stop measuring. The graphs stay"
            );
            if stop.outlined().hint(ui, hint).clicked() {
                model.stop_performance();
            }
        }
        let performance = &model.performance;
        if let Some(app) = &performance.app {
            let room = (ui.available_width() - 4.0).clamp(0.0, 320.0);
            let app = line(ui, app, theme::bold(TEXT_SIZE), TEXT_BRIGHT, room);
            ui.label(app);
        }
        let text = tr!(
            "Debug-сборка медленнее релизной",
            "A debug build is slower than a release one"
        );
        let room = ui.available_width() - 8.0;
        if room > 120.0 {
            let note = line(ui, text, theme::sans(11.0), TEXT_DIM, room);
            ui.label(note);
        }
    }

    fn foot(&self, ui: &mut Ui, performance: &Performance) {
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, BG_PANEL);
        let device = &performance.device;
        let (color, text) = match performance.state {
            State::Off if device.is_empty() => (TEXT_DIM, String::new()),
            State::Off => (
                TEXT_DIM,
                trf!("{device} — замер остановлен", "{device} — stopped"),
            ),
            _ if performance.connected && performance.app.is_none() => (
                YELLOW,
                trf!(
                    "{device} — приложение не запущено",
                    "{device} — the app is not running"
                ),
            ),
            _ if performance.connected => (GREEN, device.clone()),
            _ if performance.trouble.is_empty() => (
                YELLOW,
                trf!("{device} — подключение…", "{device} — connecting…"),
            ),
            _ => (
                YELLOW,
                trf!(
                    "{device} — нет связи: {}",
                    "{device} — no connection: {}",
                    performance.trouble
                ),
            ),
        };
        let y = rect.center().y;
        let mut right = rect.right() - 10.0;
        if let Some(battery) = performance.battery {
            let text = trf!(
                "Батарея {} % · {:.1} °C",
                "Battery {} % · {:.1} °C",
                battery.percent,
                battery.temperature
            );
            let charging = match battery.charging {
                true => tr!(" · заряжается", " · charging"),
                false => "",
            };
            let text = line(ui, &(text + charging), theme::sans(11.0), TEXT_DIM, 260.0);
            right -= text.size().x;
            draw_line(ui.painter(), right, y, text);
        }
        if !text.is_empty() {
            let dot = pos2(rect.left() + 14.0, y);
            ui.painter().circle_filled(dot, 3.0, color);
            let width = (right - rect.left() - 36.0).max(0.0);
            let text = line(ui, &text, theme::sans(11.0), TEXT_DIM, width);
            draw_line(ui.painter(), rect.left() + 24.0, y, text);
        }
    }

    fn panels(&mut self, ui: &mut Ui, performance: &Performance) {
        let samples = &performance.samples;
        let (Some(first), Some(last)) = (samples.front(), samples.back()) else {
            return;
        };
        let span = Span {
            end: last.time,
            length: (last.time - first.time).clamp(MIN_SPAN, HISTORY),
        };
        let pointed = self.pointed.take();
        let moment = pointed.unwrap_or(last.time);
        // Not everything is asked for at every moment.
        let at = |gap: f64, value: &dyn Fn(&Sample) -> bool| {
            let known = samples.iter().filter(|s| value(s));
            let distance = |s: &&Sample| (s.time - moment).abs();
            known
                .min_by(|a, b| distance(a).total_cmp(&distance(b)))
                .filter(|s| distance(s) <= gap)
        };
        let unknown = || "—".to_string();

        let cpu = at(4.0, &|s| s.cpu.is_some()).and_then(|s| s.cpu);
        let peak = performance.peak_cpu().unwrap_or(0.0);
        let processor = Panel {
            name: "cpu",
            title: tr!("Процессор", "Processor"),
            hint: tr!(
                "Доля всех ядер устройства, которую занимает приложение",
                "The share of all cores of the device the app takes"
            ),
            value: cpu.map_or_else(unknown, percent),
            notes: vec![(None, trf!("максимум {}", "peak {}", percent(peak)))],
            layers: vec![Layer {
                color: BLUE,
                value: &|s| s.cpu,
            }],
            top: scale(peak, &[10.0, 20.0, 50.0, 100.0]),
            mark: &|value| format!("{value:.0} %"),
            gap: 4.0,
        };

        let used = at(12.0, &|s| s.memory.is_some()).and_then(|s| s.memory);
        let peak = performance.peak_memory().unwrap_or_default().total();
        let kinds = kinds();
        // From the top to the bottom, as in the graph.
        let mut notes: Vec<_> = kinds
            .iter()
            .zip(MEMORY)
            .rev()
            .map(|((name, kind), color)| {
                let size = used.map_or_else(unknown, |used| size_text(kind(&used)));
                (Some(color), format!("{name} {size}"))
            })
            .collect();
        notes.push((None, trf!("максимум {}", "peak {}", size_text(peak))));
        let values = kinds
            .map(|(_, kind)| move |s: &Sample| s.memory.map(|memory| kind(&memory) as f32 / MB));
        let memory = Panel {
            name: "memory",
            title: tr!("Память", "Memory"),
            hint: tr!(
                "Память приложения (PSS), раз в несколько секунд",
                "Memory of the app (PSS), every few seconds"
            ),
            value: used.map_or_else(unknown, |used| size_text(used.total())),
            notes,
            layers: values
                .iter()
                .zip(MEMORY)
                .map(|(value, color)| Layer { color, value })
                .collect(),
            top: scale(
                peak as f32 / MB,
                &[64.0, 128.0, 256.0, 384.0, 512.0, 768.0, 1024.0],
            ),
            mark: &|value| trf!("{value:.0} МБ", "{value:.0} MB"),
            gap: 12.0,
        };

        let drawn = at(4.0, &|s| s.frames.is_some());
        let rate = |value: Option<f32>| value.map_or_else(unknown, |v| format!("{v:.0}"));
        let late = performance.late_share();
        let peak = samples.iter().filter_map(|s| s.frames);
        let peak = peak.reduce(f32::max).unwrap_or(0.0);
        let frames = Panel {
            name: "frames",
            title: tr!("Кадры в секунду", "Frames per second"),
            hint: tr!(
                "Кадры рисуются, только когда на экране что-то меняется: ноль в покое — это \
                 нормально. Игры и Flutter рисуют сами, их кадры здесь не видны",
                "Frames are drawn only when something changes on the screen: zero at rest is \
                 fine. Games and Flutter draw by themselves, their frames are not seen here"
            ),
            value: rate(drawn.and_then(|s| s.frames)),
            notes: vec![
                (
                    Some(GREEN),
                    trf!("вовремя {}", "in time {}", rate(drawn.and_then(in_time))),
                ),
                (
                    Some(RED),
                    trf!("медленные {}", "late {}", rate(drawn.and_then(|s| s.late))),
                ),
                (
                    None,
                    trf!(
                        "доля медленных {}",
                        "share of late {}",
                        late.map_or_else(unknown, percent)
                    ),
                ),
            ],
            // The bad ones are at the bottom, where even a few are seen.
            layers: vec![
                Layer {
                    color: RED,
                    value: &|s| s.late,
                },
                Layer {
                    color: GREEN,
                    value: &in_time,
                },
            ],
            top: scale(peak, &[30.0, 60.0, 90.0, 120.0, 150.0]),
            mark: &|value| format!("{value:.0}"),
            gap: 4.0,
        };

        let height = (ui.available_height() / 3.0).max(MIN_PANEL).floor();
        ui.spacing_mut().item_spacing.y = 0.0;
        let scroll = ScrollArea::vertical()
            .id_salt("performance")
            .auto_shrink(false);
        scroll.show(ui, |ui| {
            for panel in [processor, memory, frames] {
                let size = vec2(ui.available_width(), height);
                let (_, rect) = ui.allocate_space(size);
                let found = draw(ui, rect, &panel, samples, span, pointed);
                self.pointed = self.pointed.or(found);
            }
        });
        if self.pointed != pointed {
            // The panels above have been drawn with the former moment.
            ui.ctx().request_repaint();
        }
    }
}

fn in_time(sample: &Sample) -> Option<f32> {
    Some((sample.frames? - sample.late?).max(0.0))
}

/// Returns the moment under the pointer.
fn draw<'a>(
    ui: &mut Ui,
    rect: Rect,
    panel: &Panel,
    samples: impl IntoIterator<Item = &'a Sample>,
    span: Span,
    pointed: Option<f64>,
) -> Option<f64> {
    ui.painter().rect_filled(rect, 0.0, BG_CODE);
    ui.painter()
        .hline(rect.x_range(), rect.bottom() - 0.5, (1.0, BORDER));
    let column = match rect.width() < NARROW {
        true => NARROW_NUMBERS,
        false => NUMBERS,
    };
    let numbers = rect.with_max_x(rect.left() + column);
    let about = ui.interact(
        numbers,
        Id::unique(("performance", panel.name)),
        Sense::hover(),
    );
    about.widget_info(|| {
        let text = format!("{}: {}", panel.title, panel.value);
        WidgetInfo::labeled(Role::Image, true, text)
    });
    about.on_hover_text(panel.hint);
    let left = rect.left() + 14.0;
    let width = column - 18.0;
    let title = line(ui, panel.title, theme::sans(12.0), TEXT, width);
    draw_line(ui.painter(), left, rect.top() + 14.0, title);
    let value = line(ui, &panel.value, theme::bold(17.0), TEXT_BRIGHT, width);
    draw_line(ui.painter(), left, rect.top() + 34.0, value);
    for (row, (color, text)) in panel.notes.iter().enumerate() {
        let y = rect.top() + 53.0 + row as f32 * 13.5;
        let mut x = left;
        if let Some(color) = color {
            let mark = Rect::from_center_size(pos2(x + 4.0, y), vec2(8.0, 8.0));
            ui.painter().rect_filled(mark, 2.0, *color);
            x += 14.0;
        }
        let text = line(ui, text, theme::sans(10.5), TEXT_DIM, left + width - x);
        draw_line(ui.painter(), x, y, text);
    }

    let plot = Rect::from_min_max(
        pos2(numbers.right() + 46.0, rect.top() + 14.0),
        pos2(rect.right() - 14.0, rect.bottom() - 20.0),
    );
    if plot.width() < 40.0 {
        return None;
    }
    for part in 0..=2 {
        let share = part as f32 / 2.0;
        let y = (plot.bottom() - plot.height() * share).round() + 0.5;
        let stroke = Stroke::new(1.0, BORDER.gamma_multiply(0.6));
        ui.painter().hline(plot.x_range(), y, stroke);
        let mark = (panel.mark)(panel.top * share);
        let mark = line(ui, &mark, theme::sans(10.0), TEXT_DIM, 60.0);
        let x = plot.left() - 6.0 - mark.size().x;
        draw_line(ui.painter(), x, y, mark);
    }

    let x = |time: f64| plot.right() - ((span.end - time) / span.length) as f32 * plot.width();
    let y = |value: f32| plot.bottom() - (value / panel.top).min(1.0) * plot.height();
    // Runs of moments without a break, each with the heights of all layers.
    let mut runs: Vec<Vec<(f64, Vec<f32>)>> = Vec::new();
    for sample in samples {
        let values: Option<Vec<f32>> = panel.layers.iter().map(|l| (l.value)(sample)).collect();
        let Some(values) = values else {
            continue;
        };
        let mut sum = 0.0;
        let heights = values.into_iter().map(|value| {
            sum += value;
            sum
        });
        let point = (sample.time, heights.collect());
        match runs.last_mut() {
            Some(run) if run.last().is_some_and(|p| sample.time - p.0 <= panel.gap) => {
                run.push(point);
            }
            _ => runs.push(vec![point]),
        }
    }
    let painter = ui.painter().with_clip_rect(plot.expand(1.5));
    for run in &runs {
        for (index, layer) in panel.layers.iter().enumerate() {
            let above = |p: &(f64, Vec<f32>)| pos2(x(p.0), y(p.1[index]));
            let below = |p: &(f64, Vec<f32>)| match index {
                0 => pos2(x(p.0), plot.bottom()),
                _ => pos2(x(p.0), y(p.1[index - 1])),
            };
            // One mesh: polygons side by side would have seams between them.
            let fill = layer.color.gamma_multiply(0.22);
            let mut mesh = Mesh::default();
            for point in run {
                mesh.colored_vertex(above(point), fill);
                mesh.colored_vertex(below(point), fill);
            }
            for first in (0..run.len() as u32 - 1).map(|pair| pair * 2) {
                mesh.add_triangle(first, first + 1, first + 2);
                mesh.add_triangle(first + 1, first + 2, first + 3);
            }
            painter.add(mesh);
        }
        for (index, layer) in panel.layers.iter().enumerate() {
            let points: Vec<Pos2> = run.iter().map(|p| pos2(x(p.0), y(p.1[index]))).collect();
            match points[..] {
                [only] => {
                    painter.circle_filled(only, 2.0, layer.color);
                }
                _ => {
                    painter.add(Shape::line(points, Stroke::new(1.5, layer.color)));
                }
            }
        }
    }

    let foot = plot.bottom() + 10.0;
    let start = line(ui, &ago(span.length), theme::sans(10.0), TEXT_DIM, 120.0);
    let now = line(ui, &ago(0.0), theme::sans(10.0), TEXT_DIM, 120.0);
    let right = plot.right() - now.size().x;
    if plot.left() + start.size().x + 8.0 < right {
        draw_line(ui.painter(), plot.left(), foot, start);
    }
    draw_line(ui.painter(), right, foot, now);
    if let Some(time) = pointed {
        let at = x(time);
        if plot.x_range().contains(at) {
            let stroke = Stroke::new(1.0, TEXT_DIM);
            ui.painter().vline(at, plot.y_range(), stroke);
            let text = line(
                ui,
                &ago(span.end - time),
                theme::sans(10.0),
                TEXT_BRIGHT,
                120.0,
            );
            let half = text.size().x / 2.0;
            let start = (at - half).clamp(plot.left(), plot.right() - half * 2.0);
            let back =
                Rect::from_min_size(pos2(start - 3.0, foot - 7.0), vec2(half * 2.0 + 6.0, 14.0));
            ui.painter().rect_filled(back, 2.0, BG_CODE);
            draw_line(ui.painter(), start, foot, text);
        }
    }

    let response = ui.interact(
        plot,
        Id::unique(("performance-plot", panel.name)),
        Sense::hover(),
    );
    let pointer = response.hover_pos()?;
    let share = (plot.right() - pointer.x) / plot.width();
    Some(span.end - share as f64 * span.length)
}

/// Why there are no graphs, and what to do about it.
fn nothing(ui: &mut Ui, model: &Model) {
    let performance = &model.performance;
    let text = match performance.state {
        State::Off => model.performance_blocked().unwrap_or(tr!(
            "Процессор, память и кадры вашего приложения на устройстве. Запустите приложение \
             и нажмите «Начать».",
            "The processor, memory and frames of your app on the device. Run the app and press \
             \"Start\"."
        )),
        _ if performance.connected && performance.app.is_none() => tr!(
            "Приложение не запущено. Откройте его на устройстве или нажмите Run — замер начнётся \
             сам.",
            "The app is not running. Open it on the device or press Run: measuring starts by \
             itself."
        ),
        _ => tr!("Подключение к устройству…", "Connecting to the device…"),
    };
    empty_state(ui, text, |_| {});
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_are_round() {
        let steps = [10.0, 20.0, 50.0, 100.0];
        let tops = [0.0, 10.0, 10.1, 99.0, 100.0, 230.0].map(|peak| scale(peak, &steps));
        assert_eq!(tops, [10.0, 10.0, 20.0, 100.0, 100.0, 300.0]);
    }

    #[test]
    fn tells_how_long_ago() {
        let texts = [0.2, 40.0, 60.0, 125.0].map(ago);
        assert_eq!(
            texts,
            ["сейчас", "40 с назад", "1 мин назад", "2 мин 5 с назад"]
        );
    }
}
